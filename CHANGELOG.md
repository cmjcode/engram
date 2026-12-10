# Changelog

All notable changes to engram. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/);
versions follow SemVer (pre-1.0: minor bumps may break the MCP surface).

## [Unreleased]

### Fixed
- **`recall` now says when there is nothing.** Every episode needs real support: cosine ≥
  `retrieval.relevance_min_similarity` (new, default 0.45), at least half of the query's topic words (by word
  stem), an entity named in the query, or (project-scoped) being the project's own episode with some support.
  "resep rendang nenek" used to return eight unrelated episodes (cosine 0.32–0.43) with `found: true`. Facts
  about the subject need half of the topic words too ("nama istri" no longer matches `u.nama_unit`), and a
  recall carries at most 3× `limit` facts (one query listed ~330 fact IDs in `refs`).
- **Project-scoped `recall` ranks the project's own episodes first.** An episode filed under another project
  no longer counts as "this project" just because it mentions the project's entity (tabular-client, VISVA and
  VOLTUNES rollups got the ×1.35 project boost and buried "Diagnosis dan Perbaikan Pembengkakan Disk
  ENGRAM-DATA"). Topic-word overlap now also weighs into the rerank.
- **`principles(situation)` and principles in `project_context`/`recall` use a standout score.** A principle
  must stand ≥ 3 standard deviations above the median of all principles (≥ 2 with a shared topic word); the
  fixed "cosine ≥ min + 0.10" rule let a generic situation pull in five unrelated principles at 0.57–0.59.
- **`persona_context` returns the prompt in `structuredContent`** (`system_prompt`); clients that read only
  structured output got `{found, age_at_reference}` and nothing to use.
- **`timeline` honours `from`/`to`/`phase`/`limit` on the `entity` path**, keeps fact changes inside the window
  and inside `limit`, prefers episodes that start inside the window over year-long ranges, and returns life
  phases only when `phase` is given (without their episode ID lists).
- `get_episodes` no longer sends every episode twice (`episodes` and `context`); `structuredContent` is
  `{ids, missing, context}`. `who_is` drops the entity's full `episode_ids` list (165 IDs for one org).
  `memory_gaps` returns at most 15 gaps and skips "projects" that are paths, ticket numbers or phrases.
- `project_context` lists decisions newest first as its heading says (task relevance still picks which 15).
- Fact statements no longer repeat the word at the predicate/object seam ("recall recall", "entitas entitas").
- The session-start index shows at most 3 recent observations per session, so one long fix session cannot
  fill all 15 "Terbaru" lines. Lesson rules no longer break at a dot inside code (`root.join(f)`) or mid-word.
- The CLI uses the desktop app's `memory.toml` when the working folder has none (it used to create an empty
  `./vault`), and refuses a v0.3 vault before creating `db-skv/` in it; the error names the absolute vault path
  and the app's config.

## [0.9.4] - 2026-12-10

### Fixed
- **Absence facts no longer outlive the feature that ends them.** "Engram has no manual curation path" stayed
  current although `curate.rs` existed: the implementing episode was typed "discovery" and dated the same day.
  Any episode whose title/summary reports a fix or implementation (not a plan) now resolves same-topic
  problem/absence facts; `engram repair` breaks same-day ties by ingest time and skips facts from the resolver
  itself. Closing never sets `valid_to` before `valid_from`. Absence claims older than 3 days and never
  verified are marked "(klaim ketiadaan, N hari; cek kode)" in `project_context` and the SessionStart hook.
- **Fix facts are not problem facts.** "bug_fix: retell_count no longer inflates" was closed by the same day's
  bugfix episode because of the word "bug"; statements reporting a resolved state ("tidak lagi", "fixed")
  stay current, and the `bug_fix` predicate label counts as neither problem nor fix.
- **False "file no longer on disk" warnings.** Bare file names (`recall.rs`) and paths relative to a subfolder
  (`memory-extract/src/review.rs`) are matched against every repo file (skipping `target/`, `node_modules/`, …).
- **Irrelevant principles.** Topic words shared by more than 5% of principles ("pengembangan", "sistem", "guna"
  from kegunaan/penggunaan) no longer count as topic matches in `project_context`, `principles` and `recall`.
  The SessionStart hook shows no principles when embedding times out instead of the most confident ones.
- **Recall noise.** Facts about the subject need their own topic match (the evidence bonus alone pulled in
  "Pamungkas Jayuda memeriksa server engram"); project-scoped recall shows no dispositions unless asked
  (`kinds=["disposition"]`), and long queries need two shared words for a disposition; other-project episodes
  must score at least half of the best own-project hit; rollups over ~8k tokens are ranked slightly lower.
- **Near-duplicate observations collapse** in the session index, `project_context` and `recall` (same session,
  or same project and day, with mostly the same topic words). The session extractor is told to keep one fix in
  one observation and to skip process trivia ("commit already existed").
- **One date per episode everywhere.** The SessionStart hook showed the UTC ingest time (`created_at`) while
  `project_context` showed the event date; all indexes now use `Episode::index_date` (event date, then
  recorded date, then local ingest date; rollups as `2026-11-02..11-26`).

## [0.9.3] - 2026-12-10

### Fixed
- **`retell_count` no longer inflates (seen at 10,504).** Re-imported document snapshots ("Folder penting"
  updates) and agent-session turns on the same topic no longer count as retellings; only conversational and
  biographic sources do. `engram repair` recomputes inflated counts (compact rollups still count recursively).
- **Dates follow the local time zone.** "Today", fact validity, and the day of an episode recorded from a
  UTC timestamp now use the machine's local date (a 05:00 WIB session was filed under the previous day).
- Facts whose `valid_to` is today no longer show as current (same-day transient states).
- Episode index token estimates reflect the full `get_episodes` cost (text, summary, decisions, quotes)
  instead of the 600-char excerpt (every hit showed "~150 tok").
- Year-precision episodes show `2026` instead of a fake `2026-01-01`; a same-year range label is `2026`,
  not `2026–2026`.
- `project_context` always shows the session index and principles: every section has a budget share, so long
  decisions can no longer push them out.
- The SessionStart hook waits up to 4 s (was 2.5 s) and, when the server does not answer, tells the agent
  to call `project_context` instead of silently injecting nothing. The server warms the principle embedding
  cache on start.
- Sessions in non-git folders named with a random ID (client scratch workspaces) no longer create projects
  such as `e7a31be9…`.

### Added
- **`engram repair [--apply]`** (dry-run by default): applies fact lifecycle rules retroactively (older version
  facts closed by newer ones; problem/absence facts closed by a later fix fact or resolving episode on the same
  topic) and recomputes inflated `retell_count`.
- **Status section in `project_context`:** manifest version, uncommitted file count, last session with its
  next steps, and the newest note.
- Facts carry `verified_at` (set by `feedback` verdict `useful`); `project_context` marks facts as
  "(dicek <date>)" or "(belum dicek, N hari)" after 30 days.
- `compact` candidates list `principle_groups` (principles whose core sentence embeddings are ≥ 0.88 similar);
  `compact` apply accepts `principle_merges`.
- `session_activity mode=filters` returns `project_counts` (ranked by sessions, case variants merged, random-ID
  names skipped); the MCP text shows the 30 most active projects.

### Changed
- Decisions in `project_context` skip diagnoses ("Mengidentifikasi bahwa …") and proposals, merge near-duplicate
  situations, are newest first, and carry their date and `ep:` ID.
- Extraction: diagnoses are not decisions; descriptive phrases ("Fakta usang", "ambang 0,45") are rejected as
  entities and as fact subjects; at most 12 entities per episode.
- Fact lifecycle: absence facts ("tidak memiliki …", "belum ada …") count as problems, and episodes without a
  type whose title/summary reports a fix (e.g. from `remember`) close problems on the same topic.
- Principles are embedded without their shared frame ("Dalam pengembangan X, ia …"), deduplicated by embedding
  at render time, and `recall` only shows principles that share a topic word with the query.
- `recall` boosts recent episodes when the query asks for the latest ("terakhir", "terbaru", "kemarin", "latest").
- A project's own aliases (e.g. its old name) are no longer listed as sibling repositories in its group.

## [0.9.0] - 2026-12-09

### Changed
- **`project_context` rewritten for relevance and budget.** Decisions come only from the project's own
  episodes (mentions by other projects get a separate "Disebut oleh entitas/proyek lain" section). Facts are
  actor-first, deduplicated (similarity ≥ 0.85 both ways), and stale bug-fix states are dropped. Principles are
  ranked against the task (`retrieval.principle_min_relevance`, default 0.45) and deduplicated. File, path,
  URL and phrase aliases no longer appear as project names. The episode index has three buckets: recent,
  decisions & rules (still valid until superseded, `inject.decisions_window_days`), and frequently retold.
- MCP `project_context` structured output is now `{project, found, context, refs}`; `refs` lists the
  `f:`/`ls:`/principle/episode IDs that were rendered so agents can cite or curate them.
- Session-start injection uses the same buckets (`inject.decisions_pct`, `inject.frequent_pct`) and
  task-relevant principles; file history (`file_context`) no longer leaks episodes from other projects.
- Fact categories are a closed set (JSON-schema enum) and are normalised after extraction: personal
  categories only for people, transient states become `bug_fix`/`peristiwa`, unknown values become
  `lainnya` with reduced confidence and are never exclusive.
- Decisions the assistant merely proposed (`decided_by: proposal`) are no longer stored as decisions or
  lessons; a turn with only proposals is recorded as a change.
- **Two repos with the same folder name stay separate.** Sessions record each local repo root
  (`ProjectMeta.root_keys`, local only, never sent to a hub). When a name is already used by a repo at
  another root whose git remote is known and different, the new one gets a two-segment name
  (e.g. `BETA/backend`), then three. Same or unknown remote counts as the same project. Entity resolution
  refuses to merge two project entities with disjoint roots.

### Added
- **Review-gated lessons.** Lessons extracted from agent sessions start as `candidate` and reach agents
  (session-start context, `project_context`, team hub) only once `active`. `[lessons] review_gate`:
  `auto` (default; the light model scores task success, reusability and grounding against the session's
  events, then auto-accepts, auto-rejects, or queues for review), `always`, or `off` (old behaviour).
  Existing lessons stay active. New statuses `candidate | rejected | superseded`, new kinds `workflow` and
  `debugging_pattern`, new fields `applicability`, `tags`, `eval`, `source_session`, `evidence_events`.
  CLI `engram lessons list|show|create|approve|reject|supersede|evaluate|promote`; API
  `POST /api/subjects/{s}/lessons`, `.../lessons/evaluate`, `.../lessons/{id}/{action}`; `curate_lesson`
  gains `create | approve | reject | supersede | skill`; candidates show Approve/Reject buttons in the UI.
- **Session activity.** Session spools are exposed as a normalised event model
  (`engram.session_event.v1`: prompts, commands with exit codes, file edits, MCP calls, errors, token usage).
  MCP tool `session_activity` (search / summary / event / filters, read-only, 15 tools in the full profile);
  API `GET /api/sessions/{id}/events|summary`, `GET /api/subjects/{s}/activity[/filters|/export]`;
  CLI `engram sessions list|show|export`; session detail in the UI shows lenses for tokens, files changed,
  failures with retry outcome, and MCP calls. Token usage is captured for Claude Code. Events stay in JSONL
  files under `vault/sessions/`; nothing new is written to the database.
- **Agent Skills.** `agent-skills/` ships four skills (`engram-recall`, `engram-distill`, `engram-promote`,
  `engram-handoff`) plus a Claude Code plugin and marketplace manifest. `engram skills install|uninstall|status`
  (and a card in Settings) manage them in `~/.agents/skills` and `~/.claude/skills`; hand-edited files are
  never overwritten or removed without `--force`.
- **Lesson to project skill.** `engram lessons promote <id>` writes an active lesson to
  `.agents/skills/<slug>/SKILL.md`. Refused when the lesson is not active, has no `applicability`, or matches
  a secret pattern; never overwrites without `--force`.
- **Session handoff.** `engram handoff list|export|resume` continues a session in the same client (native
  resume) or another one (from a redacted brief saved with owner-only permissions). The new session carries
  an `[engram-handoff ...]` marker that links it to its source. Launch arguments are verified for Claude
  Code, Antigravity and Gemini CLI; Codex, Cursor and OpenCode are marked unverified.
- **Session-store import.** `engram sessions sync [--client] [--since] [--dry-run]` imports sessions from
  clients without engram hooks; Codex CLI (`~/.codex/sessions`) is supported. Off by default
  (`schedule.session_sync_secs`); hook-captured sessions are skipped and re-reading is idempotent.
- Lesson curation: MCP tool `curate_lesson` (archive / restore / edit; reason prefix `salah:` means "wrong,
  never revive"), API `PATCH|DELETE /api/subjects/{s}/lessons/{id}`, `?status=` filter on the lesson list.
  Rejected lessons are not revived by a teammate bundle import.
- CLI `engram recategorize [--apply]`: dry-run (default) or rewrite stored fact categories with the new
  normalisation rules.

## [0.7.1] - 2026-12-06

### Fixed
- **Vault no longer grows without bound (seen at 38 GB for ~100 MB of data).** A pulled snapshot that still
  referenced merged entities had its `entity_ids` unioned back into local episodes, then `finish_import`
  removed them again with one full rewrite of the episode *per merged entity*. That cycle repeated on every
  sync, and SurrealKV kept every overwritten version in its value log. Pulled rows are now repointed to the
  final merge target before they are compared, so unchanged rows are not written at all. Leftover references
  are repointed in one transaction that writes each episode once.
- Old physical versions are reclaimed: the scheduler runs `ALTER SYSTEM COMPACT` every
  `schedule.storage_compact_hours` (default 24, 0 = off), and automatic exports keep only the newest
  `schedule.export_keep` folders (default 7, 0 = keep all). New CLI: `engram vault compact` (stop the
  server/desktop app first) compacts the database and prunes old exports right away.

## [0.7.0] - 2026-12-01

### Added
- **People & organizations is now plain CRUD with the name as identity.** Entity names and aliases are unique
  per subject (compared after normalisation). Renaming keeps the ID and turns the old name into an alias;
  renaming (or adding an alias) to a name another entity already owns merges both into one ID after a
  preview. The owner of the name survives; the subject's own entity always survives. Merged entities no
  longer appear anywhere. The old "Merge into…" search box is replaced by the inline editor.
- The extraction resolver reuses an existing entity with the same name even when the LLM guessed a different
  kind (e.g. `FOX` as org vs project), and never attaches an alias that another entity owns or that the user
  removed.
- Entity merge (manual, review approval, rename) is computed first and written in **one transaction** under
  the subject lock. It also rejects facts that become self-referential, retracts duplicate or
  self-referencing kinship edges, and closes or redirects open `entity_merge` reviews.
- API: `POST /api/subjects/{s}/entities`, `PATCH /api/subjects/{s}/entities/{id}` (`merge=true` to confirm a
  name clash), `GET|POST /api/subjects/{s}/entities/duplicates`. MCP `curate` gains `rename_entity`,
  `create_entity`, `find_duplicates`. CLI: `engram entities rename <id> <name> [--apply]`,
  `engram entities duplicates [--apply]`.
- UI: "Duplicate names" panel listing entities that share a name/alias, with one-click merge into the
  selected entity.

### Fixed
- Sync no longer undoes curation: a merged entity stays merged, name/kind/description come from the side with
  the newest `curated_at` (not the side that merely bumped `mention_count`), removed aliases stay removed,
  retracted kinship stays retracted, and references written by a stale computer to a merged entity are
  redirected after import (`SyncReport.repointed`).

## [0.4.0] - 2026-11-12

### Breaking
- **SurrealDB 4 + SurrealKV.** Storage moves from SurrealDB 3.3 (RocksDB) to SurrealDB 4.0 with the pure-Rust
  SurrealKV engine (RocksDB was removed in SurrealDB 4). The database now lives in `<vault>/db-skv/`; a vault
  that still has a v0.3 RocksDB `db/` refuses to open with a message explaining the migration.
  `vault.engine = "rocksdb"` is accepted as an alias of `"surrealkv"` with a warning.
- **Vault migration from v0.3:** with engram 0.3 run `engram backup vault-v3.tar.gz`, then with engram 0.4
  run `engram vault migrate-v3 vault-v3.tar.gz`. Records are restored, embeddings recomputed, and the old
  `db/` is renamed to `db-rocksdb-v3.bak/` (delete it once everything works). Hub tables (`hub_*`) are not part
  of the backup; a hub server re-creates them empty.

### Added
- Embedding engram in another Rust application: `memory_store::Store::from_db`, `memory_server::AppState::embedded`
  (no bearer token, for in-process calls of `memory_server::router`), and `memory-server` features `ui` (web UI)
  and `hub` (team hub), both on by default. `default-features = false` keeps only `/api/*`, `/mcp` and `/api/health`.
- Dual licence: AGPL-3.0-or-later, or the internal commercial licence in `LICENSE-COMMERCIAL`.
- **Team hub** (`engram serve --hub`, new crate `memory-hub`): shared project memory moves from the git
  repository to a server. Sign in with Google or GitHub (same verified email = one account), JWT access tokens
  with rotating refresh tokens, personal access tokens for CI (`ENGRAM_HUB_URL` + `ENGRAM_HUB_TOKEN`), roles
  owner / maintainer / member / reader, join key in `.engram/repo.toml` (hashed on the hub, rotatable),
  optional GitHub permission check, audit log, per-IP rate limits, and a web UI at `/hub`. The hub keeps a
  per-repo change log (`seq`): devices push only changed records and pull from their cursor. It never stores
  raw transcripts, episode text or embeddings, and rejects records that still contain redaction markers.
  Docker: `docker/docker-compose.yml` (built from source, joins an existing nginx network) and `docker/nginx-engram.conf`; `HEALTHCHECK` via `engram health`.
- CLI: `engram login [--hub URL] [--provider google|github]`, `engram logout`, `engram whoami`,
  `engram repo init | join [--github] | push [--full] [--dry-run] | pull | status | migrate | rotate-key |
  disconnect`. Teammates join automatically on their first agent session in a repo with `repo.toml`.
- Shared memory now includes project episode titles and summaries (`[repo_share] share_episodes`).

### Changed
- Dependencies aligned with OPERON: `reqwest` 0.13, `tower-http` 0.7.
- Team memory no longer writes `.engram/members/`, `README.md` or git hooks: the only committed file is
  `.engram/repo.toml`, so `git status` stays clean. `engram repo migrate` uploads existing bundles to the hub,
  removes them and the engram git hooks. Old bundles from teammates who have not migrated are still read
  (`legacy_import = true`), never written.
- Shared record IDs derive from content (lesson title key, decision situation + action, fact entity +
  predicate + object) instead of local IDs, so fact supersedes and episode compaction no longer create
  new records plus tombstones.
- MCP tool profile `operon` (`?profile=operon`, `engram mcp --profile operon`) for multi-tenant memory layers
  (one engram subject per tenant): `recall`, `remember`, `who_is`, `timeline`, `principles`, `project_context`,
  `get_episodes` only; no `family_tree`, `compact`, `memory_gaps`, `list_subjects`, `persona_context`.
- Per-subject tokens for tenant isolation: `MEMORY_SUBJECT_TOKENS=subjectA=tokenA,subjectB=tokenB`
  (`server.subject_tokens_env`). A subject token may only touch `/api/subjects/{s}/...` for its own subject,
  `POST /api/subjects` with the same id (`GET` lists only that subject), `/mcp` with the `subject` argument forced
  to it (`list_subjects` refused), and `/api/reviews/{id}` / `/api/sources/{id}` it owns; everything else answers
  `403`. The global `MEMORY_TOKEN` keeps full access.
- Score category `business_fact`: short, flat business statements ("Outlet Bandung tutup sejak September 2026",
  "Target omzet Q4 naik 15%") with two business terms, or one term plus a number, are promoted to the episode
  threshold instead of being dropped as small talk. Thresholds are unchanged; "ok makasih" is still dropped.
- Project groups: projects sharing a tag (e.g. `#VOLTUNES`) form a group. `project_context` for one
  repo now adds an "Ekosistem grup" section: the umbrella project's shared architecture, a map of every
  sibling repo (role + tech stack), cross-repo conventions and recent group sessions. Membership also
  comes from a `GROUP/repo` prefix or a parent folder named after the tag. `recall` with `project`
  keeps sibling repos in scope at lower priority; a group name covers the whole group. Opt out with
  `group: false`; extra budget via `retrieval.group_budget_tokens` (default 3000).
- `LICENSE` (AGPL-3.0-or-later), `CONTRIBUTING.md`, `SECURITY.md`, this changelog.
- `README.en.md`: English documentation.
- `server.json` for the official MCP Registry (`io.github.cmjcode/engram`), `Dockerfile` and
  `ghcr.io/cmjcode/engram` image; `docker.yml` publishes the image and the registry entry on each tag.
- `ci.yml`: fmt, clippy, tests, shellcheck and `server.json` validation on every push and PR.
- `scripts/install-mcp.sh` runs on Linux as well as macOS (token persisted via `~/.config/environment.d`).
- UI: "start all services" button; parallel backend health check.
- UI: "Setup .engram" button on project cards linked to a git repo (creates the `.engram/` team
  memory folder in one click); the projects API now reports each project's `.engram` state.
- Project metadata (schema v3, `project_meta` table): git repository (typed or auto-detected from
  `.git/config` of the session folder), notes with Obsidian-style `[[Project]]` links plus backlinks,
  and group tags. The Projects page filters and groups by tag; `project_context` now reports the
  repository, tags and related projects to agents. API: `GET/PUT /api/subjects/{s}/projects/meta`.
- Obsidian-style project graph: `[[Project]]` links written in remembered text and session observations
  are stored on the episode (`links`) and count as backlinks ("linked in memory") next to note backlinks.
  `GET /api/subjects/{s}/projects/graph?project=&depth=&tags=&entities=` returns project, tag and entity
  nodes with `link`, `mention`, `tag` and `entity` edges (global, or a local graph around one project).
  The UI adds a *Project graph* page and a *Graph* tab per project (canvas, pan/zoom/drag, search, filters,
  text adjacency list); `project_context` lists linked and mutually-mentioning projects.
- `engram projects remap <plan.json> [--apply]`: move episodes, sessions, sources and lessons of old
  data to the right project and add group tags; dry run by default, `null` clears a project.

- Team memory through the git repository: everyone with access to a repo shares its project lessons,
  decisions and facts via `<repo>/.engram/`. Bundle format v2 writes one canonical JSON file per record
  under `members/<name>-<hash>/` per device, so git merges never conflict; re-exporting unchanged memory
  writes nothing. Storage and search stay in embedded SurrealDB; the bundle carries distilled text only.
- Imports are non-destructive: shared decisions become decision episodes, shared facts go through normal
  reconciliation, and records withdrawn by their author arrive as tombstones (episode quarantined, fact
  closed with `valid_to`). Imported memory is never re-exported.
- Automation: SessionStart/SessionEnd queue `repo_import`/`repo_export` jobs, `engram repo hooks`
  installs `post-merge`, `post-checkout` and `pre-commit` git hooks (`engram hook git repo-sync|repo-export`),
  and the scheduler checks known repos (`[repo_share]` in `memory.toml`). engram never commits.
- CLI `engram repo init [--hooks] | status | export [--dry-run] | import | hooks [--remove]`, routed
  through the running server when there is one. UI panel "Memori tim lewat repo git" on the project
  page; API `GET/POST /api/subjects/{s}/projects/share`.
- `ingest_distilled` accepts known structure (`obs_type`, decisions, entities, facts, concepts) in
  `meta.extraction`.
- Project graph as a rotating 3D globe (default) with a 2D toggle, still offline and dependency-free
  (hand-written perspective projection on the existing canvas, code moved to `ui/graph.js`). Drag to
  rotate, Shift+drag or two fingers to pan, wheel or pinch to zoom; auto-rotation on the global graph.
- Graph detail panel: kind, memory count, last activity, tags, neighbours grouped by edge kind with the
  reason for each link, and *Open*, *Focus here* (local graph without leaving the page, Back works) and
  *Copy name* actions. Shareable URLs `#graf/<project>?depth=N`; "Open full graph" link on project pages.
- Graph colouring by node kind, group tag (with a clickable legend that highlights a group) or activity;
  "Active within 7/30/90 days" filter. Edge tooltips explain why two nodes are linked. Keyboard: arrows
  step through nodes, Enter opens, Esc closes, `/` search, `m` 2D/3D, `r` auto-rotate.
- Graph API nodes carry `last_at` (latest memory of a project; tags and entities inherit the newest of
  their projects).
- `scripts/ui-graph-smoke.mjs`: mock-DOM smoke test for the graph, run by `cargo test` when Node is present.

### Fixed
- Project attribution per git repository: a watched folder that holds many repos (e.g. `FOX/`,
  `VOLTUNES/`) is now summarised per repo, each under its repo name with the folder label as group tag,
  instead of one memory labelled with the folder name.
- Claude Code scratchpad folders (`/tmp/claude-*/<encoded project>/...`) map back to the session's real
  project, and OS temp folders (`/var/folders/.../T`) are no longer recorded as projects.

### Changed
- Project graph: clicking a node now selects it and opens the detail panel; double-click (or Enter)
  opens the project, tag or entity as before.
- `build.sh` no longer contains credentials; it reads them from the environment, `~/.config/engram/notarize.env`
  or the macOS Keychain.

## [0.1.2] - 2026-11-05
### Added
- UI: left sidebar with Global / Work / Personal navigation groups, responsive top bar.
### Fixed
- Tab indicator and race condition when switching menus quickly.

## [0.1.1] - 2026-11-05
### Changed
- UI refresh (sidebar layout, narrow-screen support).

## [0.0.16] - 2026-11-05
### Added
- Agent session memory via `engram hook <client> <event>` (SessionStart context injection, per-tool
  observations, Stop/PreCompact summaries, lessons per project).
- Installers for Cursor, Codex CLI and Windsurf; `coding` tool profile; profile badges in the UI.
- MCP spec 2026-07-28: `title`, `annotations`, `outputSchema`, `structuredContent` on every tool.
- `engram import-claude-memory`, `engram repo export|import`.
### Fixed
- Date/time handling.

## [0.0.15] - 2026-11-04
### Fixed
- Folder watch (inbox) reliability.

## [0.0.14] - 2026-11-03
### Added
- Inbox folder watch.

## [0.0.12] - 2026-11-03
### Added
- Non-destructive semantic compaction (`compact`), detail views.
- `engram bench eval|tune|export-gold`: gold-set evaluation and threshold tuning for the extraction pipeline.

## [0.0.11] - 2026-11-02
### Added
- LLM service management in the UI.

## [0.1.0] - 2026-11-02
### Fixed
- Embedding server status.

## [0.0.9] - 2026-11-02
### Added
- Encrypted Google Drive sync (`engram sync`), reprocess and service status.

## [0.0.7] - 2026-11-01
### Fixed
- Hook handling; LLM error variant in pipeline tests.

## [0.0.5] - 2026-10-31
### Added
- `engram` CLI.
### Changed
- Project renamed from "mnemonic-memory" to **engram**.

## [0.0.4] - 2026-10-31
### Added
- `scripts/install-mcp.sh`.

## [0.0.3] - 2026-10-31
### Added
- Desktop auto-update, new design, "install agent" panel.

## [0.0.2] - 2026-10-31
### Added
- `install.sh` one-line installer.

## [0.0.1] - 2026-10-31
- First release: Rust workspace, SurrealDB vault, extraction pipeline, UI, MCP server.

[Unreleased]: https://github.com/cmjcode/engram/compare/v0.1.2...HEAD
[0.1.2]: https://github.com/cmjcode/engram/compare/v0.1.1...v0.1.2
[0.1.1]: https://github.com/cmjcode/engram/compare/v0.0.16...v0.1.1
[0.0.16]: https://github.com/cmjcode/engram/compare/v0.0.15...v0.0.16
[0.0.15]: https://github.com/cmjcode/engram/compare/v0.0.14...v0.0.15
[0.0.14]: https://github.com/cmjcode/engram/compare/v0.0.12...v0.0.14
[0.0.12]: https://github.com/cmjcode/engram/compare/v0.0.11...v0.0.12
[0.0.11]: https://github.com/cmjcode/engram/compare/v0.1.0...v0.0.11
[0.1.0]: https://github.com/cmjcode/engram/compare/v0.0.9...v0.1.0
[0.0.9]: https://github.com/cmjcode/engram/compare/v0.0.7...v0.0.9
[0.0.7]: https://github.com/cmjcode/engram/compare/v0.0.5...v0.0.7
[0.0.5]: https://github.com/cmjcode/engram/compare/v0.0.4...v0.0.5
[0.0.4]: https://github.com/cmjcode/engram/compare/v0.0.3...v0.0.4
[0.0.3]: https://github.com/cmjcode/engram/compare/v0.0.2...v0.0.3
[0.0.2]: https://github.com/cmjcode/engram/compare/v0.0.1...v0.0.2
[0.0.1]: https://github.com/cmjcode/engram/releases/tag/v0.0.1
