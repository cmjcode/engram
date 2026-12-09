---
name: engram-promote
description: Publish an approved engram lesson as a project Agent Skill file (.agents/skills/<name>/SKILL.md) so every agent that opens the repository loads it. Use when the user asks to make a lesson permanent, share it with the team through the repository, or turn it into a skill.
metadata:
  engram_managed: true
---

# Promote a lesson to a project skill

An approved lesson lives in the user's engram vault. Promoting it writes a `SKILL.md`
into the repository, where it is committed and read by any agent, including agents that
do not use engram.

## Steps

1. Find the lesson: `engram lessons list --status active --project <name>`.
2. Preview the file: `engram lessons promote <id> --preview`.
   With MCP: `curate_lesson` with `action="skill"` returns the draft and its path without
   writing anything.
3. Show the preview to the user and wait for their go-ahead.
4. Write it from the repository root: `engram lessons promote <id>`. Add `--claude` to
   also copy it to `.claude/skills/`. Existing files are never overwritten unless you
   pass `--force`.
5. Tell the user which files were written, so they can review and commit them.

## When promotion is refused

- The lesson is not `active`: it must be approved first (see the engram-distill skill).
- `applicability` is empty: a skill's description decides when a harness loads it, so it
  must name a trigger. Edit the lesson, then try again.
- The text matches a secret pattern: remove the value from the lesson. The file will be
  committed.

## Rules

- Do not commit or push the new file yourself unless the user asks.
- Do not edit the generated frontmatter keys that start with `engram_`; engram uses them
  to link the file back to the lesson.
