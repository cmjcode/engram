//! Server MCP (Model Context Protocol): agent AI mengambil memori lewat tool.
//!
//! Transport: stdio (`engram mcp`, satu pesan JSON per baris) dan Streamable HTTP
//! (`POST /mcp` → respons JSON; `GET /mcp` → stream SSE keep-alive untuk klien
//! yang membukanya). Server ini stateless: tidak memakai `Mcp-Session-Id`, sesuai
//! spesifikasi 2026-07-28, dan tetap menerima klien 2024-11-05 s/d 2025-11-25.
//!
//! Logika temporal & guardrail ada di sisi server, sehingga LLM klien mana pun
//! mendapat konteks yang sama jujurnya. Deskripsi tool ditulis dalam bahasa
//! Inggris (pemilihan tool oleh LLM lebih stabil dan bisa dipakai pengguna
//! non-Indonesia); teks hasil mengikuti bahasa isi vault.
//!
//! [`Profile`] memilih subset tool yang diekspos: `full` (bawaan), `coding`
//! (hanya tool yang berguna di sesi koding, agar tidak membebani konteks), atau
//! `operon` (lapisan memori multi-tenant: satu subjek per tenant, tanpa tool
//! lintas subjek atau pemeliharaan).
//!
//! Bila request HTTP datang dengan token per subjek (lihat [`crate::BoundSubject`]),
//! argumen `subject` setiap `tools/call` dipaksa ke subjek itu dan `list_subjects`
//! ditolak, sehingga satu tenant tidak bisa membaca memori tenant lain.

use std::time::Duration;

use axum::Json;
use axum::extract::{Extension, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use schemars::JsonSchema;
use schemars::generate::SchemaSettings;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use memory_retrieve::RecallQuery;

use crate::{AppState, BoundSubject};

/// Versi protokol yang ditawarkan bila klien meminta versi yang tidak dikenal.
pub const PROTOCOL_VERSION: &str = "2026-07-28";
const SUPPORTED: &[&str] = &["2026-07-28", "2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

/// Subset tool yang diekspos ke klien.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Profile {
    /// Semua tool (memori hidup + proyek).
    #[default]
    Full,
    /// Hanya tool untuk sesi koding: konteks proyek, recall, simpan keputusan,
    /// entitas, kronologi, prinsip kerja.
    Coding,
    /// Lapisan memori multi-tenant (OPERON): recall, remember, entitas, kronologi,
    /// prinsip, konteks proyek, episode. Tanpa `family_tree`, `compact`,
    /// `memory_gaps`, `list_subjects`, `persona_context`.
    Operon,
}

/// Tool yang masuk profil `coding`, urut sesuai prioritas pemakaian.
pub const CODING_TOOLS: &[&str] =
    &["project_context", "recall", "get_episodes", "remember", "feedback", "who_is", "timeline", "principles", "curate_lesson"];

/// Tool yang masuk profil `operon`, urut sesuai prioritas pemakaian agen tenant.
pub const OPERON_TOOLS: &[&str] = &["recall", "remember", "who_is", "timeline", "principles", "project_context", "get_episodes"];

impl Profile {
    pub const ALL: [Profile; 3] = [Profile::Full, Profile::Coding, Profile::Operon];

    pub fn parse(s: &str) -> Option<Profile> {
        match s.trim().to_ascii_lowercase().as_str() {
            "" | "full" | "all" => Some(Profile::Full),
            "coding" | "code" | "dev" => Some(Profile::Coding),
            "operon" => Some(Profile::Operon),
            _ => None,
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Profile::Full => "full",
            Profile::Coding => "coding",
            Profile::Operon => "operon",
        }
    }

    /// Daftar tool profil ini urut prioritas; `None` = semua tool (urutan definisi).
    pub fn order(self) -> Option<&'static [&'static str]> {
        match self {
            Profile::Full => None,
            Profile::Coding => Some(CODING_TOOLS),
            Profile::Operon => Some(OPERON_TOOLS),
        }
    }

    pub fn includes(self, tool: &str) -> bool {
        self.order().is_none_or(|list| list.contains(&tool))
    }
}

fn schema(props: Value, required: &[&str]) -> Value {
    json!({"type": "object", "properties": props, "required": required})
}

/// Skema JSON (draft 2020-12, subschema inline, tanpa `$schema`) untuk `outputSchema`.
fn out_schema<T: JsonSchema>() -> Value {
    let mut generator = SchemaSettings::draft2020_12()
        .with(|s| {
            s.inline_subschemas = true;
            s.meta_schema = None;
        })
        .into_generator();
    generator.root_schema_for::<T>().to_value()
}

/// Bentuk `structuredContent` tool `project_context`: teks konteks yang sama dengan
/// `content[0].text` (sudah diurutkan & dipangkas anggaran) plus ID butir yang tampil.
/// API HTTP `project-context` tetap mengembalikan `ProjectContext` penuh.
#[derive(JsonSchema)]
#[allow(dead_code)]
struct ProjectContextOut {
    project: String,
    found: bool,
    context: String,
    refs: memory_retrieve::ContextRefs,
}

/// Bentuk `structuredContent` tool `recall`. Klien seperti Claude Code membaca objek ini,
/// bukan `content[0].text`; dulu isinya `RecallResult` utuh (disposisi beserta kutipan
/// bukti, ringkasan episode) tanpa anggaran, hingga ~380 KB untuk `limit: 6`. Kini isinya
/// teks konteks yang sama (sudah dipangkas anggaran) plus ID butir untuk `get_episodes`.
/// API HTTP `recall` tetap mengembalikan `RecallResult` penuh.
#[derive(serde::Serialize, JsonSchema)]
struct RecallOut {
    found: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    note: Option<String>,
    context: String,
    refs: RecallRefs,
}

#[derive(serde::Serialize, JsonSchema)]
struct RecallRefs {
    episodes: Vec<String>,
    facts: Vec<String>,
    principles: Vec<String>,
    dispositions: Vec<String>,
}

impl RecallOut {
    fn from_result(r: memory_retrieve::RecallResult) -> Self {
        RecallOut {
            found: r.found,
            note: r.note,
            refs: RecallRefs {
                episodes: r.episodes.into_iter().map(|e| e.id).collect(),
                facts: r.facts.into_iter().map(|f| f.id).collect(),
                principles: r.principles.into_iter().map(|p| p.id).collect(),
                dispositions: r.dispositions.into_iter().map(|d| d.id).collect(),
            },
            context: r.context,
        }
    }
}

/// Bentuk `structuredContent` tool `principles`: pernyataan + ID bukti (ambil isinya lewat
/// `get_episodes`), bukan `PrincipleView` utuh beserta kutipan tiap episode bukti.
#[derive(serde::Serialize, JsonSchema)]
struct PrincipleOut {
    id: String,
    statement: String,
    domain: String,
    confidence: f32,
    relevance: f32,
    evidence: Vec<String>,
}

impl PrincipleOut {
    fn from_view(v: &memory_retrieve::PrincipleView) -> Self {
        PrincipleOut {
            id: v.principle.id.clone(),
            statement: v.principle.statement.clone(),
            domain: v.principle.domain.clone(),
            confidence: v.principle.confidence,
            relevance: v.relevance,
            evidence: v.evidence.iter().map(|e| e.id.clone()).collect(),
        }
    }
}

fn subject_prop() -> Value {
    json!({"type": "string", "description": "Memory subject ID (default: the vault's default subject)"})
}

/// Petunjuk perilaku tool untuk klien (spesifikasi MCP `ToolAnnotations`).
#[derive(Clone, Copy)]
struct Hints {
    read_only: bool,
    destructive: bool,
    idempotent: bool,
}

/// Hanya membaca vault; aman dipanggil tanpa konfirmasi pengguna.
const READ: Hints = Hints { read_only: true, destructive: false, idempotent: true };
/// Menambah data (tidak mengubah/menghapus yang ada); teks sama akan dideteksi duplikat.
const APPEND: Hints = Hints { read_only: false, destructive: false, idempotent: true };
/// Mengubah status butir yang ada secara reversibel (arsip/pulihkan), tanpa menghapus.
const REVERSIBLE: Hints = Hints { read_only: false, destructive: false, idempotent: true };
/// Menilai butir yang ada: reversibel, tetapi `useful` menaikkan keyakinan tiap kali dipanggil.
const ASSESS: Hints = Hints { read_only: false, destructive: false, idempotent: false };
/// Mengubah status fakta/episode yang ada (non-destruktif, tetapi layak dikonfirmasi).
const MUTATE: Hints = Hints { read_only: false, destructive: true, idempotent: false };

fn tool(name: &str, title: &str, description: &str, input: Value, output: Value, h: Hints) -> Value {
    json!({
        "name": name,
        "title": title,
        "description": description,
        "inputSchema": input,
        "outputSchema": output,
        "annotations": {
            "title": title,
            "readOnlyHint": h.read_only,
            "destructiveHint": h.destructive,
            "idempotentHint": h.idempotent,
            // Vault lokal milik pengguna, bukan dunia terbuka (web, API pihak ketiga).
            "openWorldHint": false
        }
    })
}

/// Semua definisi tool (profil `full`).
fn all_tools() -> Vec<Value> {
    let date = |d: &str| json!({"type": "string", "description": format!("{d} (YYYY-MM-DD)")});
    vec![
        tool(
            "project_context",
            "Project context",
            "Get the full cross-tool context of a project, repository, or service before working on it: the project entity, architecture and configuration facts that hold now, technical decisions and bug fixes, the subject's relevant engineering principles, and related past sessions. When the project belongs to a project group (a shared tag such as 'VOLTUNES', or a parent folder named after one), the result also maps every sibling repository in the group, the umbrella project's shared architecture, cross-repo conventions, and recent group sessions. Passing the group name itself (e.g. 'VOLTUNES') gives the whole group. Call this at the start of a coding task.",
            schema(
                json!({
                    "project": {"type": "string", "description": "Project, repository, or service name (e.g. 'LLM-MEMORY' or 'BACKEND/api-data-warehouse')"},
                    "task": {"type": "string", "description": "The specific task or topic being worked on (optional; focuses the result)"},
                    "group": {"type": "boolean", "description": "Include the context of the whole project group (sibling repos sharing a tag). Default true"},
                    "subject": subject_prop(),
                    "budget": {"type": "integer", "minimum": 200, "maximum": 50000, "description": "Approximate token budget for the text result (default from config, ~2500)"}
                }),
                &["project"],
            ),
            out_schema::<ProjectContextOut>(),
            READ,
        ),
        tool(
            "recall",
            "Recall memories",
            "Search the subject's memory (technical decisions, project architecture, bug root causes, stories, facts, work/life principles, traits) with hybrid vector + keyword + graph retrieval. Every fact is labelled 'current' or 'past' with its validity range. Set 'project' to prioritise one project/repository, 'from'/'to' for a time window, and 'as_of' to see memory as it stood on that date. Results come back as a compact index by default; call get_episodes with the IDs you need.",
            schema(
                json!({
                    "query": {"type": "string", "description": "Question, topic, bug, or feature/project name"},
                    "project": {"type": "string", "description": "Filter/prioritise a project or service name (e.g. 'LLM-MEMORY' or 'BACKEND/api-master-sensor'). Sibling repos in the same project group (shared tag, e.g. 'VOLTUNES') stay in scope at lower priority; a group name covers the whole group"},
                    "group": {"type": "boolean", "description": "With 'project': also search sibling repos in the same project group. Default true"},
                    "subject": subject_prop(),
                    "from": date("Start of time window"),
                    "to": date("End of time window"),
                    "as_of": date("View memory as of this date"),
                    "kinds": {"type": "array", "items": {"type": "string", "enum": ["episode", "fact", "principle", "disposition"]}, "description": "Restrict result kinds"},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 50},
                    "detail": {"type": "string", "enum": ["index", "full"], "description": "'index' (default): one line per hit with its ID, date, type and token cost, so you can fetch only what matters with get_episodes; 'full': summaries and fact history inline"},
                    "budget": {"type": "integer", "minimum": 200, "maximum": 50000, "description": "Approximate token budget for the text result"}
                }),
                &["query"],
            ),
            out_schema::<RecallOut>(),
            READ,
        ),
        tool(
            "remember",
            "Remember",
            "Save a new technical decision, project architecture note, bug root cause, work preference, or personal story/fact to cross-tool long-term memory. The ingestion pipeline filters small talk, so it is safe to call proactively. Identical text is detected as a duplicate. The result says what the note became: the episode(s) and facts extracted, or that it was filtered out; with 'wait' 0 it returns at once with state 'pending'. To record an approach that was tried and rejected, say so explicitly (what was tried, why it failed, what to do instead) so later sessions do not retry it.",
            schema(
                json!({
                    "text": {"type": "string", "description": "What to remember, in the user's own words where possible. Write [[Project]] to link another project (Obsidian-style); links show up as backlinks and in the project graph."},
                    "source": {"type": "string", "description": "Origin as '<client>:<project>', e.g. 'claude-code:LLM-MEMORY' or 'codex:api-master-sensor'"},
                    "project": {"type": "string", "description": "Related project/repository name (optional; derived from 'source' when it has the '<client>:<project>' form)"},
                    "wait": {"type": "integer", "minimum": 0, "maximum": 60, "description": "Seconds to wait for extraction so the result can report what was stored (default 8; 0 = do not wait)"},
                    "subject": subject_prop()
                }),
                &["text"],
            ),
            out_schema::<crate::api::RememberOutcome>(),
            APPEND,
        ),
        tool(
            "who_is",
            "Entity details",
            "Details of an entity in the subject's memory (person, project/repository, component/file, tool/technology, organisation, place, concept): aliases, kinship (for people), facts that still hold, history of changes, and episodes mentioning it.",
            schema(json!({"name": {"type": "string", "description": "Entity name or alias"}, "subject": subject_prop()}), &["name"]),
            out_schema::<memory_retrieve::WhoIs>(),
            READ,
        ),
        tool(
            "timeline",
            "Timeline",
            "Chronological sequence of episodes and fact changes, optionally filtered by entity/project ('entity'), life or project phase ('phase'), or time window. Pass 'anchor' (an episode ID from recall or the session index) to see what happened before and after that memory in the same project.",
            schema(
                json!({
                    "subject": subject_prop(),
                    "entity": {"type": "string", "description": "Person, project, component, or place name"},
                    "phase": {"type": "string", "description": "Life phase or project phase"},
                    "from": date("Start"), "to": date("End"),
                    "limit": {"type": "integer", "minimum": 1, "maximum": 500},
                    "anchor": {"type": "string", "description": "Episode ID to centre the timeline on (from recall / get_episodes / session index)"},
                    "before": {"type": "integer", "minimum": 0, "maximum": 50, "description": "Episodes before the anchor (default 3)"},
                    "after": {"type": "integer", "minimum": 0, "maximum": 50, "description": "Episodes after the anchor (default 3)"},
                    "project": {"type": "string", "description": "Restrict the anchor neighbourhood to this project (default: the anchor's project)"}
                }),
                &[],
            ),
            out_schema::<memory_retrieve::Timeline>(),
            READ,
        ),
        tool(
            "get_episodes",
            "Get episodes",
            "Fetch the full details of specific memories by ID (text, summary, decisions, facts, files touched, concepts, lessons, source). Use after recall, timeline, or the session-start index; always batch several IDs in one call. Roughly 300-1000 tokens per episode.",
            schema(
                json!({
                    "ids": {"type": "array", "items": {"type": "string"}, "minItems": 1, "maxItems": 25, "description": "Episode IDs (with or without the 'ep:' prefix)"},
                    "subject": subject_prop(),
                    "budget": {"type": "integer", "minimum": 200, "maximum": 50000, "description": "Approximate token budget for the text result"}
                }),
                &["ids"],
            ),
            out_schema::<GetEpisodesOut>(),
            READ,
        ),
        tool(
            "principles",
            "Principles",
            "The subject's working principles, engineering standards, preferences, and decision patterns, each backed by several real episodes across time and projects, ranked by relevance to the given situation.",
            schema(
                json!({
                    "situation": {"type": "string", "description": "The situation or decision at hand. With it, only principles relevant to it are returned; without it, the strongest principles by confidence"},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 30, "description": "Maximum principles (default 8)"},
                    "subject": subject_prop()
                }),
                &[],
            ),
            json!({"type": "object", "properties": {"principles": {"type": "array", "items": out_schema::<PrincipleOut>()}}, "required": ["principles"]}),
            READ,
        ),
        tool(
            "persona_context",
            "Persona context",
            "A ready-to-use system prompt for answering AS the subject: speaking style, principles, relevant memories, and anti-fabrication rules. Set 'as_of' for the subject's 'version' on a given date.",
            schema(json!({"question": {"type": "string"}, "as_of": date("Reference date"), "subject": subject_prop()}), &["question"]),
            json!({
                "type": "object",
                "properties": {
                    "found": {"type": "boolean"},
                    "system_prompt": {"type": "string", "description": "The persona system prompt to answer as the subject"},
                    "age_at_reference": {"type": ["integer", "null"], "description": "Subject's age on the reference date, when known"}
                },
                "required": ["found", "system_prompt"]
            }),
            READ,
        ),
        tool(
            "family_tree",
            "Family tree",
            "The subject's family tree: relations told directly and derived relations (grandparents, cousins, in-laws).",
            schema(json!({"subject": subject_prop()}), &[]),
            out_schema::<memory_retrieve::FamilyTree>(),
            READ,
        ),
        tool(
            "memory_gaps",
            "Memory gaps",
            "Gaps in the subject's memory (life phases with few stories, people mentioned only once) to guide the next interview questions.",
            schema(json!({"subject": subject_prop()}), &[]),
            json!({
                "type": "object",
                "properties": {
                    "gaps": {"type": "array", "items": {
                        "type": "object",
                        "properties": {
                            "gap": {"type": "string"},
                            "target": {"type": ["string", "null"]},
                            "description": {"type": "string"},
                            "priority": {"type": "integer"}
                        },
                        "required": ["gap", "description", "priority"]
                    }}
                },
                "required": ["gaps"]
            }),
            READ,
        ),
        tool(
            "list_subjects",
            "List subjects",
            "List the subjects (people) whose memory is stored in this vault.",
            schema(json!({}), &[]),
            json!({"type": "object", "properties": {"subjects": {"type": "array", "items": out_schema::<memory_core::Subject>()}}, "required": ["subjects"]}),
            READ,
        ),
        tool(
            "compact",
            "Compact memory",
            "Summarise and compact memory non-destructively, keeping the original evidence. mode='candidates' lists clusters of similar episodes, overlapping facts per entity, and open reviews; mode='apply' submits a curated plan (episode_rollups mark micro-episodes as retellings of a new canonical episode, fact_merges merge duplicate facts, fact_closures close outdated facts, fact_rejections drop transient states, principle_merges merge principles that say the same thing); mode='auto' runs the compaction with the server's own LLM.",
            schema(
                json!({
                    "subject": subject_prop(),
                    "mode": {"type": "string", "enum": ["candidates", "apply", "auto"], "description": "Operation mode (default: 'apply' when a plan is given, otherwise 'candidates')"},
                    "plan": {
                        "type": "object",
                        "description": "Compaction plan for mode='apply'",
                        "properties": {
                            "episode_rollups": {
                                "type": "array",
                                "items": schema(json!({
                                    "episode_ids": {"type": "array", "items": {"type": "string"}},
                                    "title": {"type": "string"},
                                    "summary": {"type": "string"},
                                    "text": {"type": "string"}
                                }), &["episode_ids", "title", "summary", "text"])
                            },
                            "fact_merges": {
                                "type": "array",
                                "items": schema(json!({
                                    "keep_id": {"type": "string"},
                                    "absorb_ids": {"type": "array", "items": {"type": "string"}},
                                    "predicate": {"type": "string"},
                                    "object_text": {"type": "string"}
                                }), &["keep_id", "absorb_ids"])
                            },
                            "fact_closures": {
                                "type": "array",
                                "items": schema(json!({
                                    "fact_id": {"type": "string"},
                                    "valid_to": {"type": "string"},
                                    "superseded_by": {"type": "string"}
                                }), &["fact_id"])
                            },
                            "fact_rejections": {"type": "array", "items": {"type": "string"}},
                            "review_decisions": {
                                "type": "array",
                                "items": schema(json!({
                                    "review_id": {"type": "string"},
                                    "decision": {"type": "string", "enum": ["approve", "reject", "keep_both"]},
                                    "note": {"type": "string"}
                                }), &["review_id", "decision"])
                            },
                            "principle_merges": {
                                "type": "array",
                                "description": "Merge duplicate principles (from candidates.principle_groups): evidence moves to keep_id, absorbed ones are rejected",
                                "items": schema(json!({
                                    "keep_id": {"type": "string"},
                                    "absorb_ids": {"type": "array", "items": {"type": "string"}}
                                }), &["keep_id", "absorb_ids"])
                            }
                        }
                    }
                }),
                &[],
            ),
            json!({
                "type": "object",
                "properties": {
                    "mode": {"type": "string", "enum": ["candidates", "apply", "auto"]},
                    "candidates": out_schema::<memory_extract::compact::CompactCandidates>(),
                    "report": out_schema::<memory_extract::compact::CompactReport>()
                },
                "required": ["mode"]
            }),
            MUTATE,
        ),
        tool(
            "curate_lesson",
            "Curate a project lesson",
            "Review, write, or edit project lessons (recurring conventions, corrections, pitfalls, discoveries, workflows, debugging patterns; shown as 'ls:<id>' in project_context and the session-start context). Only lessons with status 'active' reach agents; extracted or authored lessons start as 'candidate' until reviewed. action='create' writes a new candidate from a session (kind, title, detail, applicability, optional tags, session_id or project, evidence_events); it always needs human review, so never approve your own candidate without the user's consent. action='approve' activates a candidate; action='reject' drops it for good; action='supersede' replaces it with the active lesson 'replacement'. action='archive' hides a lesson from every context (non-destructive; start 'reason' with 'salah:' when it is wrong so extraction and team sync never revive it); action='restore' makes it active again; action='edit' changes title, detail, kind, applicability, or tags. action='skill' returns the SKILL.md draft and target path for an active lesson without writing any file. Never put secrets, internal hostnames, or personal data in a lesson.",
            schema(
                json!({
                    "subject": subject_prop(),
                    "id": {"type": "string", "description": "Lesson ID, with or without the 'ls:' prefix (not needed for action='create')"},
                    "action": {"type": "string", "enum": ["create", "approve", "reject", "supersede", "archive", "restore", "edit", "skill"], "description": "What to do with the lesson"},
                    "reason": {"type": "string", "description": "archive/reject/supersede: why. Prefix 'salah:' when the lesson is wrong (it will not come back)"},
                    "title": {"type": "string", "description": "create/edit: short imperative title"},
                    "detail": {"type": "string", "description": "create/edit: what failed, what worked, and how to verify it"},
                    "kind": {"type": "string", "enum": ["convention", "correction", "pitfall", "discovery", "workflow", "debugging_pattern"], "description": "create/edit: lesson kind"},
                    "applicability": {"type": "string", "description": "create/edit: when the lesson applies (trigger: a command, path, or error message)"},
                    "tags": {"type": "array", "items": {"type": "string"}, "description": "create/edit: tags (full replacement on edit)"},
                    "session_id": {"type": "string", "description": "create: the agent session the lesson comes from"},
                    "project": {"type": "string", "description": "create: project name when there is no session_id"},
                    "evidence_events": {"type": "array", "items": {"type": "string"}, "description": "create: session event IDs ('ev:...') from session_activity that support the lesson"},
                    "replacement": {"type": "string", "description": "supersede: ID of the active lesson that replaces this one"}
                }),
                &["action"],
            ),
            out_schema::<memory_core::model::Lesson>(),
            REVERSIBLE,
        ),
        tool(
            "feedback",
            "Rate a memory item",
            "Tell the memory that an item it just gave you is wrong, stale, or useful, right after you checked it against the code or the user. Use the IDs shown in project_context, recall, and the session-start context: 'f:<id>' (fact), 'ls:<id>' (lesson), 'ep:<id>' (episode), or a principle ID. verdict='stale': it was true but no longer holds (a fact is closed as history; a lesson is archived; an episode loses importance). verdict='wrong': it was never true (a fact is rejected; a lesson is archived as wrong and never revived; an episode is quarantined). verdict='useful': it was correct and helped (confidence rises slightly). Nothing is deleted; every change can be undone through curation.",
            schema(
                json!({
                    "subject": subject_prop(),
                    "id": {"type": "string", "description": "Item ID with its prefix as shown: 'f:...', 'ls:...', 'ep:...', or a principle ID"},
                    "verdict": {"type": "string", "enum": ["useful", "wrong", "stale"], "description": "Your assessment of the item"},
                    "note": {"type": "string", "description": "Optional: why (e.g. what the code shows now)"}
                }),
                &["id", "verdict"],
            ),
            out_schema::<memory_extract::feedback::FeedbackOutcome>(),
            ASSESS,
        ),
        tool(
            "session_activity",
            "Search agent session activity",
            "Inspect the raw activity of past AI-agent sessions (prompts, shell commands, file edits and reads, MCP calls, errors, token usage), as captured by the engram hooks. Use it to answer 'what was actually run', to find a failed command and whether the retry succeeded, or to gather evidence event IDs before writing a lesson. mode='search' (default) finds events across sessions (filter by query, project, client, session_id, from/to, kinds, failed_only); mode='summary' summarises one session (files changed, failures with retry outcome, MCP usage, tokens); mode='event' returns the full text of the given event IDs; mode='filters' lists the available clients, projects, and date range. This is raw activity, not distilled memory: prefer recall or project_context for decisions and facts.",
            schema(
                json!({
                    "subject": subject_prop(),
                    "mode": {"type": "string", "enum": ["search", "summary", "event", "filters"], "description": "What to return (default 'search')"},
                    "query": {"type": "string", "description": "search: words that must all appear in the tool name, summary, or text"},
                    "project": {"type": "string", "description": "search: restrict to a project"},
                    "client": {"type": "string", "description": "search: restrict to a client (e.g. 'claude-code')"},
                    "session_id": {"type": "string", "description": "search: restrict to one session; summary: the session to summarise"},
                    "from": date("search: start of time window"),
                    "to": date("search: end of time window"),
                    "kinds": {"type": "array", "items": {"type": "string", "enum": ["prompt", "assistant", "tool_call", "command", "file_edit", "file_read", "mcp", "usage", "error", "handoff"]}, "description": "search: restrict event kinds"},
                    "failed_only": {"type": "boolean", "description": "search: only failed commands, tool calls, and errors"},
                    "ids": {"type": "array", "items": {"type": "string"}, "description": "event: event IDs ('ev:...') to fetch in full"},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 500, "description": "search: max events (default 50)"},
                    "budget": {"type": "integer", "minimum": 200, "maximum": 50000, "description": "Approximate token budget for the text result"}
                }),
                &[],
            ),
            json!({
                "type": "object",
                "properties": {
                    "mode": {"type": "string", "enum": ["search", "summary", "event", "filters"]},
                    "events": {"type": "array", "items": out_schema::<memory_core::trace::SessionEvent>()},
                    "summary": out_schema::<memory_extract::activity::SessionSummary>(),
                    "filters": out_schema::<memory_extract::activity::ActivityFilters>()
                },
                "required": ["mode"]
            }),
            READ,
        ),
        tool(
            "curate",
            "Curate entities",
            "Manually curate the knowledge graph. Entity names are unique identities: one name (or alias) = one entity. action='find_entities' searches entities by name/alias (query, optional kind). action='rename_entity' renames entity 'id' to 'name' (optionally replacing 'aliases' or changing 'kind'); the old name becomes an alias. If the new name or an alias already belongs to another entity, the result is a merge preview, and calling again with confirm=true merges them into one ID (the existing owner of the name survives; the subject's own entity always survives). action='create_entity' adds an entity (name, kind); an existing name returns its owner instead. action='find_duplicates' lists groups of entities that share a name/alias. action='merge_entities' merges entity 'from' into 'into' when both are the same thing although named differently: aliases, facts, kinship, episodes and project metadata move to 'into', duplicate facts are absorbed, and 'from' is kept as status 'merged' (non-destructive). Run with dry_run=true first to preview; a real merge requires confirm=true.",
            schema(
                json!({
                    "subject": subject_prop(),
                    "action": {"type": "string", "enum": ["find_entities", "rename_entity", "create_entity", "find_duplicates", "merge_entities"], "description": "Curation action"},
                    "id": {"type": "string", "description": "rename_entity: ID of the entity to edit"},
                    "name": {"type": "string", "description": "rename_entity/create_entity: the (new) unique name"},
                    "aliases": {"type": "array", "items": {"type": "string"}, "description": "rename_entity: full replacement alias list (omit to keep); create_entity: initial aliases"},
                    "query": {"type": "string", "description": "find_entities: name or alias to search (substring)"},
                    "kind": {"type": "string", "description": "find_entities: optional kind filter; rename_entity/create_entity: entity kind (person, project, org, component, tool, place, event, object, concept)"},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 200, "description": "find_entities: max results (default 20)"},
                    "from": {"type": "string", "description": "merge_entities: ID of the entity to absorb"},
                    "into": {"type": "string", "description": "merge_entities: ID of the entity to keep"},
                    "canonical_name": {"type": "string", "description": "merge_entities: optional new canonical name for 'into'; the old name becomes an alias"},
                    "dry_run": {"type": "boolean", "description": "merge_entities: only preview the impact"},
                    "force": {"type": "boolean", "description": "merge_entities: allow merging entities of different kinds"},
                    "confirm": {"type": "boolean", "description": "merge_entities: must be true for a real (non dry-run) merge; rename_entity: true to merge when the name is already taken"}
                }),
                &["action"],
            ),
            json!({
                "type": "object",
                "properties": {
                    "action": {"type": "string"},
                    "entities": {"type": "array", "items": out_schema::<memory_core::model::Entity>()},
                    "report": out_schema::<memory_extract::curate::MergeReport>(),
                    "outcome": out_schema::<memory_extract::curate::EditOutcome>(),
                    "duplicates": {"type": "array", "items": out_schema::<memory_extract::curate::DuplicateGroup>()}
                },
                "required": ["action"]
            }),
            MUTATE,
        ),
    ]
}

fn entity_line(e: &memory_core::model::Entity) -> String {
    let aliases = if e.aliases.is_empty() { String::new() } else { format!(" alias: {}", e.aliases.join(", ")) };
    format!("- [{}] {} ({:?}, {} sebutan){aliases}", e.id, e.name, e.kind, e.mention_count)
}

async fn curate(st: &AppState, subject: &str, args: &Value) -> Result<Value, String> {
    let s = |k: &str| args[k].as_str().map(str::trim).filter(|v| !v.is_empty()).map(str::to_string);
    match s("action").as_deref() {
        Some("find_entities") => {
            let q = s("query").ok_or("query wajib diisi")?;
            let kind = s("kind").map(|k| memory_core::model::EntityKind::parse(&k));
            let limit = args["limit"].as_u64().unwrap_or(20).clamp(1, 200) as usize;
            let list = st.rt.pipeline.find_entities(subject, &q, kind, limit).await.map_err(|e| e.to_string())?;
            let mut out = format!("{} entitas cocok dengan '{q}':\n", list.len());
            for e in &list {
                out.push_str(&entity_line(e));
                out.push('\n');
            }
            Ok(text_result(out, Some(json!({"action": "find_entities", "entities": list}))))
        }
        Some("merge_entities") => {
            let req = memory_extract::curate::MergeEntitiesIn {
                from: s("from").ok_or("from wajib diisi")?,
                into: s("into").ok_or("into wajib diisi")?,
                canonical_name: s("canonical_name"),
                dry_run: args["dry_run"].as_bool().unwrap_or(false),
                force: args["force"].as_bool().unwrap_or(false),
            };
            if !req.dry_run && args["confirm"].as_bool() != Some(true) {
                return Err("merge sungguhan wajib confirm=true (jalankan dry_run=true dulu untuk pratinjau)".into());
            }
            let r = st.rt.pipeline.merge_entities_manual(subject, &req).await.map_err(|e| e.to_string())?;
            let name =
                |e: &Option<memory_core::model::Entity>, id: &str| e.as_ref().map(|x| x.name.clone()).unwrap_or_else(|| id.to_string());
            let mut out = format!(
                "{} '{}' → '{}': {} fakta, {} kekerabatan, {} episode dipindah; {} fakta kembar diserap",
                if r.dry_run { "Pratinjau merge" } else { "Merge selesai" },
                name(&r.from, &req.from),
                name(&r.into, &req.into),
                r.facts_moved,
                r.kin_moved,
                r.episodes_moved,
                r.facts_deduped
            );
            if !r.project_meta_merged.is_empty() {
                out.push_str(&format!("; metadata proyek digabung: {}", r.project_meta_merged.join(", ")));
            }
            out.push('.');
            if let Some(e) = &r.into {
                out.push('\n');
                out.push_str(&entity_line(e));
            }
            Ok(text_result(out, Some(json!({"action": "merge_entities", "report": r}))))
        }
        Some("rename_entity") => {
            use memory_extract::curate::{EditStatus, EntityEdit};
            let id = s("id").ok_or("id wajib diisi")?;
            let aliases = args["aliases"].as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect());
            let edit = EntityEdit {
                name: s("name"),
                aliases,
                kind: s("kind").map(|k| memory_core::model::EntityKind::parse(&k)),
                description: None,
                merge: args["confirm"].as_bool() == Some(true),
            };
            let o = st.rt.pipeline.update_entity(subject, &id, &edit).await.map_err(|e| e.to_string())?;
            let mut out = match o.status {
                EditStatus::MergeRequired => {
                    let mut t = String::from("Nama/alias sudah dipakai entitas lain. Penggabungan yang akan terjadi:\n");
                    for r in &o.merges {
                        let n = |e: &Option<memory_core::model::Entity>| {
                            e.as_ref().map(|x| format!("{} [{}]", x.name, x.id)).unwrap_or_default()
                        };
                        t.push_str(&format!(
                            "- {} → {}: {} fakta, {} kekerabatan, {} episode\n",
                            n(&r.from),
                            n(&r.into),
                            r.facts_moved,
                            r.kin_moved,
                            r.episodes_moved
                        ));
                    }
                    t.push_str("Panggil lagi dengan confirm=true untuk menggabungkan.");
                    t
                }
                EditStatus::Merged => format!("Digabung ({} entitas diserap).", o.merges.len()),
                EditStatus::Updated => "Diperbarui.".into(),
                _ => "Tidak ada perubahan.".into(),
            };
            if let Some(e) = &o.entity {
                out.push('\n');
                out.push_str(&entity_line(e));
            }
            Ok(text_result(out, Some(json!({"action": "rename_entity", "outcome": o}))))
        }
        Some("create_entity") => {
            let req = memory_extract::curate::EntityCreate {
                name: s("name").ok_or("name wajib diisi")?,
                kind: s("kind").map(|k| memory_core::model::EntityKind::parse(&k)).unwrap_or_default(),
                aliases: args["aliases"]
                    .as_array()
                    .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
                    .unwrap_or_default(),
                description: String::new(),
            };
            let o = st.rt.pipeline.create_entity(subject, &req).await.map_err(|e| e.to_string())?;
            let head =
                if o.status == memory_extract::curate::EditStatus::Exists { "Nama sudah dipakai; entitas yang ada:" } else { "Dibuat:" };
            let line = o.entity.as_ref().map(entity_line).unwrap_or_default();
            Ok(text_result(format!("{head}\n{line}"), Some(json!({"action": "create_entity", "outcome": o}))))
        }
        Some("find_duplicates") => {
            let groups = st.rt.pipeline.duplicate_entities(subject).await.map_err(|e| e.to_string())?;
            let mut out = format!("{} kelompok entitas berbagi nama/alias:\n", groups.len());
            for g in &groups {
                out.push_str(&format!("* {} (usulan bertahan: {})\n", g.keys.join(", "), g.survivor));
                for e in &g.entities {
                    out.push_str("  ");
                    out.push_str(&entity_line(e));
                    out.push('\n');
                }
            }
            Ok(text_result(out, Some(json!({"action": "find_duplicates", "duplicates": groups}))))
        }
        _ => Err("action harus 'find_entities', 'rename_entity', 'create_entity', 'find_duplicates', atau 'merge_entities'".into()),
    }
}

/// Satu baris teks per event sesi: ID, waktu, jenis, tanda gagal, ringkasan.
fn event_line(e: &memory_core::trace::SessionEvent) -> String {
    let fail = match (e.is_failure(), e.exit_code) {
        (true, Some(c)) => format!(" GAGAL(exit {c})"),
        (true, None) => " GAGAL".to_string(),
        _ => String::new(),
    };
    let at = e.at.get(..16).unwrap_or(&e.at).replace('T', " ");
    format!("- {} | {at} | {}{fail} | {}", e.id, e.kind.as_str(), e.summary.split_whitespace().collect::<Vec<_>>().join(" "))
}

/// Tool `session_activity`: aktivitas mentah sesi agent (bukan memori hasil distilasi).
async fn session_activity(st: &AppState, subject: &str, args: &Value) -> Result<Value, String> {
    use memory_core::trace::EventKind;
    let s = |k: &str| args[k].as_str().map(str::trim).filter(|x| !x.is_empty()).map(str::to_string);
    let p = &st.rt.pipeline;
    let mode = s("mode").unwrap_or_else(|| "search".into());
    match mode.as_str() {
        "search" => {
            let mut kinds = Vec::new();
            for k in args["kinds"].as_array().into_iter().flatten().filter_map(|v| v.as_str()) {
                let kind = EventKind::parse(k).ok_or_else(|| format!("jenis event tidak dikenal: {k}"))?;
                if !kinds.contains(&kind) {
                    kinds.push(kind);
                }
            }
            let q = memory_extract::activity::ActivityQuery {
                query: s("query"),
                project: s("project"),
                client: s("client"),
                session_id: s("session_id"),
                from: s("from"),
                to: s("to"),
                kinds,
                failed_only: args["failed_only"].as_bool().unwrap_or(false),
                limit: args["limit"].as_u64().unwrap_or(0) as usize,
            };
            let events = p.search_activity(subject, &q).await.map_err(|e| e.to_string())?;
            let mut out = String::new();
            let mut last = "";
            for e in &events {
                if e.session_id != last {
                    out.push_str(&format!(
                        "## sesi {} ({}{})\n",
                        e.session_id,
                        e.client,
                        e.project.as_deref().map(|p| format!(", {p}")).unwrap_or_default()
                    ));
                    last = &e.session_id;
                }
                out.push_str(&event_line(e));
                out.push('\n');
            }
            if events.is_empty() {
                out = "Tidak ada event sesi yang cocok.".into();
            } else {
                out.push_str("\nAmbil teks lengkap dengan mode='event' dan ids=[...].");
            }
            Ok(text_result(out, Some(json!({"mode": "search", "events": events}))))
        }
        "summary" => {
            let sid = s("session_id").ok_or("session_id wajib diisi untuk mode='summary'")?;
            let sum = p.session_summary(subject, &sid).await.map_err(|e| e.to_string())?;
            let mut out = format!(
                "Sesi {} ({}{}): {} giliran, {} event.\n",
                sum.session.id,
                sum.session.client,
                sum.session.project.as_deref().map(|p| format!(", {p}")).unwrap_or_default(),
                sum.session.prompt_counter,
                sum.events
            );
            if sum.usage_reported {
                out.push_str(&format!(
                    "Token: masuk {}, keluar {}, cache baca {}, cache tulis {}.\n",
                    sum.usage.input_tokens, sum.usage.output_tokens, sum.usage.cache_read_tokens, sum.usage.cache_write_tokens
                ));
            } else {
                out.push_str("Token: tidak dilaporkan client ini.\n");
            }
            if let Some(t) = &sum.first_prompt {
                out.push_str(&format!("Permintaan awal: {}\n", t.split_whitespace().collect::<Vec<_>>().join(" ")));
            }
            if !sum.files_modified.is_empty() {
                out.push_str("\n## Berkas diubah\n");
                for f in sum.files_modified.iter().take(40) {
                    out.push_str(&format!("- {} ({}x)\n", f.path, f.edits));
                }
            }
            if !sum.failures.is_empty() {
                out.push_str("\n## Kegagalan\n");
                for f in sum.failures.iter().take(30) {
                    let outcome = serde_json::to_value(f.outcome).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default();
                    out.push_str(&format!(
                        "- {} | {} | percobaan ulang: {outcome}\n",
                        f.event_id,
                        f.summary.split_whitespace().collect::<Vec<_>>().join(" ")
                    ));
                }
            }
            if !sum.mcp.is_empty() {
                out.push_str("\n## MCP\n");
                for m in &sum.mcp {
                    out.push_str(&format!("- {}/{}: {}x ({} gagal)\n", m.server, m.tool, m.calls, m.failed));
                }
            }
            Ok(text_result(out, Some(json!({"mode": "summary", "summary": sum}))))
        }
        "event" => {
            let ids: Vec<String> = args["ids"].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(str::to_string)).collect();
            if ids.is_empty() {
                return Err("ids wajib diisi untuk mode='event'".into());
            }
            let events = p.events_by_ids(subject, &ids, 8000).await.map_err(|e| e.to_string())?;
            let mut out = String::new();
            for e in &events {
                out.push_str(&event_line(e));
                out.push('\n');
                if let Some(t) = e.text.as_deref().filter(|t| !t.trim().is_empty()) {
                    out.push_str(t.trim_end());
                    out.push_str("\n\n");
                }
            }
            if events.is_empty() {
                out = "Event tidak ditemukan.".into();
            }
            Ok(text_result(out, Some(json!({"mode": "event", "events": events}))))
        }
        "filters" => {
            let mut f = p.activity_filters(subject).await.map_err(|e| e.to_string())?;
            // Agent cukup melihat proyek teraktif (ratusan nama memboroskan konteks); UI memakai API lengkap.
            const TOP: usize = 30;
            let total = f.project_counts.len();
            f.project_counts.truncate(TOP);
            f.projects = f.project_counts.iter().map(|(n, _)| n.clone()).collect();
            let listed: Vec<String> = f.project_counts.iter().map(|(n, c)| format!("{n} ({c})")).collect();
            let more =
                if total > TOP { format!(" … dan {} proyek lain (cari dengan project=<nama>)", total - TOP) } else { String::new() };
            let out = format!(
                "{} sesi ({} s.d. {}).\nClient: {}\nProyek teraktif (jumlah sesi): {}{more}\nJenis event: {}",
                f.sessions,
                f.from.as_deref().unwrap_or("?"),
                f.to.as_deref().unwrap_or("?"),
                f.clients.join(", "),
                listed.join(", "),
                f.kinds.join(", ")
            );
            Ok(text_result(out, Some(json!({"mode": "filters", "filters": f}))))
        }
        m => Err(format!("mode tidak dikenal: {m} (search|summary|event|filters)")),
    }
}

/// Daftar tool untuk `tools/list` sesuai profil.
pub fn tools(profile: Profile) -> Value {
    let mut v: Vec<Value> = all_tools().into_iter().filter(|t| profile.includes(t["name"].as_str().unwrap_or(""))).collect();
    if let Some(order) = profile.order() {
        // Urutkan sesuai prioritas pemakaian profil.
        v.sort_by_key(|t| order.iter().position(|n| Some(*n) == t["name"].as_str()).unwrap_or(usize::MAX));
    }
    Value::Array(v)
}

fn text_result(text: String, structured: Option<Value>) -> Value {
    let mut r = json!({"content": [{"type": "text", "text": text}], "isError": false});
    if let Some(s) = structured {
        r["structuredContent"] = s;
    }
    r
}

/// Anggaran token teks dari argumen `budget` (bawaan `retrieval.tool_budget_tokens`).
fn budget_tokens(st: &AppState, args: &Value) -> usize {
    args["budget"].as_u64().map(|b| b as usize).unwrap_or(st.rt.cfg.retrieval.tool_budget_tokens).clamp(200, 50_000)
}

/// Semua tool lewat sini: teks hasil dipotong ke anggaran (pagar terakhir), sehingga
/// tidak ada tool yang membanjiri konteks klien.
async fn call_tool(st: &AppState, name: &str, args: &Value) -> Result<Value, String> {
    let mut v = call_tool_inner(st, name, args).await?;
    let mut max_tokens = budget_tokens(st, args);
    // `project_context` tanpa `budget` eksplisit mendapat tambahan anggaran untuk bagian grup.
    if name == "project_context" && args["budget"].as_u64().is_none() && args["group"].as_bool() != Some(false) {
        max_tokens = (max_tokens + st.rt.cfg.retrieval.group_budget_tokens).min(50_000);
    }
    let max_chars = max_tokens * 4 + 400;
    if let Some(text) = v["content"][0]["text"].as_str()
        && text.chars().count() > max_chars
    {
        let cut = memory_retrieve::fit_text(text, max_chars);
        v["content"][0]["text"] = json!(cut);
    }
    // `structuredContent.context` (dibaca klien yang mengutamakan keluaran terstruktur)
    // tunduk pada pagar yang sama dengan teks.
    if let Some(text) = v["structuredContent"]["context"].as_str()
        && text.chars().count() > max_chars
    {
        let cut = memory_retrieve::fit_text(text, max_chars);
        v["structuredContent"]["context"] = json!(cut);
    }
    // Pagar terakhir untuk SELURUH `structuredContent`: klien seperti Claude Code membacanya
    // alih-alih teks, jadi tool yang menaruh daftar penuh di sana (timeline, family_tree,
    // session_activity, compact, curate, ...) bisa membanjiri konteks walau teksnya sudah
    // dipangkas. Ruang tambahan untuk ID/metadata di luar teks.
    let structured_max = max_chars + STRUCTURED_SLACK_CHARS;
    if let Some(sc) = v.get_mut("structuredContent")
        && shrink_json(sc, structured_max)
        && let Some(text) = v["content"][0]["text"].as_str()
    {
        v["content"][0]["text"] =
            json!(format!("{text}\n\n[structuredContent dipangkas ke anggaran; persempit query/parameter atau ambil detail per ID]"));
    }
    Ok(v)
}

/// Episode yang ditampilkan `who_is` (teks dan `structuredContent` sama).
const WHO_IS_EPISODES: usize = 10;

/// Celah memori paling banyak per panggilan `memory_gaps` (urut prioritas).
const MAX_GAPS: usize = 15;

/// Bentuk `structuredContent` tool `get_episodes`: teks konteks (sudah dalam anggaran) plus ID.
#[derive(serde::Serialize, JsonSchema)]
struct GetEpisodesOut {
    /// ID episode yang tampil di `context`.
    ids: Vec<String>,
    /// ID yang diminta tetapi tidak ada / bukan milik subjek ini.
    missing: Vec<String>,
    context: String,
}

/// Lama tunggu bawaan `remember` agar hasil ekstraksi bisa dilaporkan (detik).
const REMEMBER_WAIT_SECS: u64 = 8;

/// Ruang tambahan (karakter) `structuredContent` di atas anggaran teks.
const STRUCTURED_SLACK_CHARS: usize = 2048;
/// String yang dipendekkan penyusut tidak dibuat lebih pendek dari ini.
const SHRINK_MIN_STRING: usize = 80;

fn json_len(v: &Value) -> usize {
    serde_json::to_string(v).map(|s| s.len()).unwrap_or(0)
}

/// Kecilkan `v` sampai hasil serialisasinya ≤ `max` byte dengan tetap mempertahankan
/// bentuknya (agar masih sah terhadap `outputSchema`): hanya memotong ekor array (urutan
/// = peringkat, jadi butir teratas bertahan) dan memendekkan string panjang. Kunci objek
/// tidak pernah dibuang. Mengembalikan `true` bila ada yang dipangkas.
fn shrink_json(v: &mut Value, max: usize) -> bool {
    let mut changed = false;
    for _ in 0..64 {
        let size = json_len(v);
        if size <= max {
            break;
        }
        if !shrink_step(v, size - max) {
            break;
        }
        changed = true;
    }
    changed
}

/// Satu langkah: turun ke anak terbesar selama ia mendominasi; di array yang bobotnya
/// tersebar, buang elemen ekor sampai `excess` byte tertutup; di string, potong.
fn shrink_step(v: &mut Value, excess: usize) -> bool {
    match v {
        Value::Array(a) if !a.is_empty() => {
            let sizes: Vec<usize> = a.iter().map(json_len).collect();
            let total: usize = sizes.iter().sum();
            let (big, &big_size) = sizes.iter().enumerate().max_by_key(|(_, s)| **s).unwrap_or((0, &0));
            if (a.len() == 1 || big_size * 2 > total) && shrink_step(&mut a[big], excess) {
                return true;
            }
            let mut removed = 0;
            while removed < excess && a.pop().is_some() {
                removed += sizes[a.len()] + 1;
            }
            true
        }
        Value::Object(o) => {
            let mut keys: Vec<(String, usize)> = o.iter().map(|(k, x)| (k.clone(), json_len(x))).collect();
            keys.sort_by_key(|k| std::cmp::Reverse(k.1));
            keys.into_iter().any(|(k, _)| o.get_mut(&k).is_some_and(|x| shrink_step(x, excess)))
        }
        Value::String(s) => {
            let n = s.chars().count();
            if n <= SHRINK_MIN_STRING {
                return false;
            }
            let keep = n.saturating_sub(excess + 1).max(SHRINK_MIN_STRING);
            *s = format!("{}…", s.chars().take(keep).collect::<String>());
            true
        }
        _ => false,
    }
}

async fn call_tool_inner(st: &AppState, name: &str, args: &Value) -> Result<Value, String> {
    let subject = st.resolve_subject(args["subject"].as_str()).await;
    if !memory_core::ids::is_valid_id(&subject) {
        return Err(format!("subjek tidak valid: {subject}"));
    }
    let s = |k: &str| args[k].as_str().filter(|v| !v.is_empty()).map(str::to_string);
    let r = &st.rt.retriever;
    let e = |e: memory_retrieve::RetrieveError| e.to_string();
    match name {
        "recall" => {
            let q = RecallQuery {
                subject,
                query: s("query").ok_or("query wajib diisi")?,
                project: s("project"),
                from: s("from"),
                to: s("to"),
                as_of: s("as_of"),
                kinds: args["kinds"]
                    .as_array()
                    .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
                    .unwrap_or_default(),
                limit: args["limit"].as_u64().map(|x| x as usize),
                // Agent: indeks ringkas dulu, detail per ID lewat get_episodes.
                detail: Some(s("detail").unwrap_or_else(|| "index".into())),
                budget: args["budget"].as_u64().map(|x| x as usize),
                skip_group: args["group"].as_bool() == Some(false),
            };
            let res = r.recall(&q).await.map_err(e)?;
            let text = res.context.clone();
            Ok(text_result(text, Some(json!(RecallOut::from_result(res)))))
        }
        "project_context" => {
            let project = s("project").ok_or("project wajib diisi")?;
            let opts = memory_retrieve::ToolOpts {
                budget_tokens: args["budget"].as_u64().map(|_| budget_tokens(st, args)),
                skip_group: args["group"].as_bool() == Some(false),
            };
            let pc = r.project_context_with(&subject, &project, s("task").as_deref(), &opts).await.map_err(e)?;
            // Klien yang menampilkan `structuredContent` (mis. Claude Code) tidak melihat teks
            // `content`; dulu objek ini memuat 40 fakta, 15 keputusan, dan prinsip penuh tanpa
            // urutan dan tanpa anggaran. Kini isinya teks konteks yang sama (sudah diurutkan &
            // dipangkas) plus ID butir yang tampil, untuk get_episodes/compact/curate_lesson.
            let slim = json!({"project": pc.project, "found": pc.found, "context": pc.context, "refs": pc.refs});
            Ok(text_result(pc.context.clone(), Some(slim)))
        }
        "get_episodes" => {
            let ids: Vec<String> =
                args["ids"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
            if ids.is_empty() {
                return Err("ids wajib diisi".into());
            }
            let d = r.get_episodes(&subject, &ids, budget_tokens(st, args)).await.map_err(e)?;
            // Isi episode cukup sekali: dulu `structuredContent` memuat `episodes` utuh DAN
            // `context` (teks yang sama), sehingga biayanya dua kali anggaran.
            let slim = GetEpisodesOut {
                ids: d.episodes.iter().map(|x| x.id.clone()).collect(),
                missing: d.missing.clone(),
                context: d.context.clone(),
            };
            Ok(text_result(d.context, Some(json!(slim))))
        }
        "who_is" => {
            let name = s("name").ok_or("name wajib diisi")?;
            match r.who_is(&subject, &name).await.map_err(e)? {
                Some(w) => {
                    let mut t = format!("{} ({})", w.entity.name, w.entity.kind.label_id());
                    if let Some(rel) = &w.relation_to_subject {
                        t.push_str(&format!(", {rel} dari subjek"));
                    }
                    if !w.entity.aliases.is_empty() {
                        t.push_str(&format!("\nAlias: {}", w.entity.aliases.join(", ")));
                    }
                    for f in &w.current_facts {
                        t.push_str(&format!("\n- {} (berlaku sekarang)", f.statement));
                    }
                    for f in &w.history {
                        t.push_str(&format!(
                            "\n- {} (dulu, {}–{})",
                            f.statement,
                            f.valid_from.as_deref().unwrap_or("?"),
                            f.valid_to.as_deref().unwrap_or("?")
                        ));
                    }
                    for k in &w.kin {
                        t.push_str(&format!("\n- {}: {}{}", k.relation, k.name, if k.inferred { " (turunan)" } else { "" }));
                    }
                    for ep in w.episodes.iter().take(WHO_IS_EPISODES) {
                        t.push_str(&format!("\n- [ep:{}] ({}) {}", ep.id, ep.time, ep.title));
                    }
                    // Daftar seluruh ID episode entitas (165 untuk FOX) tidak berguna bagi agen:
                    // `episodes` sudah memuat yang terbaru beserta judulnya.
                    let mut w = w;
                    w.entity.episode_ids.clear();
                    w.episodes.truncate(WHO_IS_EPISODES);
                    Ok(text_result(t, Some(json!(w))))
                }
                None => Ok(text_result(format!("Tidak ada catatan tentang '{name}'."), None)),
            }
        }
        "timeline" => {
            let tl = match s("anchor") {
                Some(anchor) => {
                    let before = args["before"].as_u64().unwrap_or(3) as usize;
                    let after = args["after"].as_u64().unwrap_or(3) as usize;
                    r.timeline_around(&subject, &anchor, before, after, s("project").as_deref()).await.map_err(e)?
                }
                None => r
                    .timeline(
                        &subject,
                        s("entity").as_deref(),
                        s("phase").as_deref(),
                        s("from").as_deref(),
                        s("to").as_deref(),
                        args["limit"].as_u64().unwrap_or(100) as usize,
                    )
                    .await
                    .map_err(e)?,
            };
            // Fase hidup hanya bila diminta, dan tanpa daftar ID episodenya: dulu setiap
            // `timeline` membawa fase "paruh baya" dengan ratusan `episode_ids`.
            let mut tl = tl;
            if s("phase").is_some() {
                for ph in &mut tl.phases {
                    ph.episode_ids.clear();
                }
            } else {
                tl.phases.clear();
            }
            let t = tl
                .items
                .iter()
                .map(|i| {
                    if i.kind == "episode" {
                        let line = memory_retrieve::index_line(
                            &i.id,
                            i.date.as_deref().unwrap_or("?"),
                            i.obs_type.as_deref(),
                            i.project.as_deref(),
                            &i.label,
                            i.approx_tokens,
                        );
                        if i.anchor { format!("{line} <- jangkar") } else { line }
                    } else {
                        format!("- {} [{}] {} ({})", i.date.as_deref().unwrap_or("?"), i.kind, i.label, i.id)
                    }
                })
                .collect::<Vec<_>>()
                .join("\n");
            Ok(text_result(if t.is_empty() { "Tidak ada catatan.".into() } else { t }, Some(json!(tl))))
        }
        "principles" => {
            let limit = args["limit"].as_u64().map(|x| x as usize).unwrap_or(8).clamp(1, 30);
            let situation = s("situation");
            // Dengan situasi: hanya yang relevan (tanpa kembar). Tanpa situasi: urutan keyakinan.
            // Dulu seluruh prinsip (ratusan, beserta bukti) masuk `structuredContent` (~1,6 MB).
            let ps = match situation.as_deref() {
                Some(sit) => match r.relevant_principles_measured(&subject, sit, limit).await.map_err(e)? {
                    Some(ps) => ps,
                    // Dulu sama-sama `[]` dengan "tidak ada yang relevan": agen menyimpulkan
                    // subjek tak punya prinsip untuk situasi itu, padahal embedding sedang gagal.
                    None => {
                        let note = "Relevansi prinsip tidak bisa diukur: layanan embedding tidak merespons. Hasil kosong ini \
                                    BUKAN berarti tidak ada prinsip yang relevan; coba lagi nanti, atau panggil principles \
                                    tanpa situation untuk daftar menurut keyakinan.";
                        return Ok(text_result(note.into(), Some(json!({"principles": [], "unavailable": true, "note": note}))));
                    }
                },
                None => memory_retrieve::dedup_principles(r.principles(&subject, None).await.map_err(e)?, limit),
            };
            let out: Vec<PrincipleOut> = ps.iter().map(PrincipleOut::from_view).collect();
            let t = out
                .iter()
                .map(|p| {
                    format!(
                        "- {} (keyakinan {:.2}; bukti: {})",
                        p.statement,
                        p.confidence,
                        p.evidence.iter().map(|e| format!("[ep:{e}]")).collect::<Vec<_>>().join("")
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            let empty = if situation.is_some() {
                "Tidak ada prinsip yang cukup relevan dengan situasi ini."
            } else {
                "Belum ada prinsip yang cukup bukti."
            };
            Ok(text_result(if t.is_empty() { empty.into() } else { t }, Some(json!({"principles": out}))))
        }
        "persona_context" => {
            let pc = r.persona_context(&subject, &s("question").ok_or("question wajib diisi")?, s("as_of").as_deref()).await.map_err(e)?;
            // Prompt-nya wajib ada di `structuredContent`: Claude Code hanya menampilkan objek itu,
            // dan dulu agen hanya menerima `{found, age_at_reference}` tanpa prompt sama sekali.
            Ok(text_result(
                pc.system_prompt.clone(),
                Some(json!({"found": pc.found, "system_prompt": pc.system_prompt, "age_at_reference": pc.age_at_reference})),
            ))
        }
        "family_tree" => {
            let tree = r.family_tree(&subject).await.map_err(e)?;
            let names: std::collections::HashMap<&str, &str> = tree.nodes.iter().map(|n| (n.id.as_str(), n.name.as_str())).collect();
            let self_id = tree.nodes.iter().find(|n| n.is_self).map(|n| n.id.as_str());
            let t = tree
                .edges
                .iter()
                .filter(|e| Some(e.to.as_str()) == self_id)
                .map(|e| {
                    format!("- {}: {}{}", e.label, names.get(e.from.as_str()).unwrap_or(&"?"), if e.inferred { " (turunan)" } else { "" })
                })
                .collect::<Vec<_>>()
                .join("\n");
            Ok(text_result(if t.is_empty() { "Belum ada data kekerabatan.".into() } else { t }, Some(json!(tree))))
        }
        "remember" => {
            let wait = std::time::Duration::from_secs(args["wait"].as_u64().unwrap_or(REMEMBER_WAIT_SECS).min(60));
            let o = crate::api::remember_and_report(
                st,
                &subject,
                &s("text").ok_or("text wajib diisi")?,
                s("source").as_deref(),
                s("project").as_deref(),
                wait,
            )
            .await
            .map_err(|e| e.to_string())?;
            Ok(text_result(o.summary(), Some(json!(o))))
        }
        "memory_gaps" => {
            let gaps = st.rt.pipeline.memory_gaps(&subject).await.map_err(|e| e.to_string())?;
            let gaps: Vec<_> = gaps.into_iter().take(MAX_GAPS).collect();
            let t = gaps.iter().map(|g| format!("- {}", g.description)).collect::<Vec<_>>().join("\n");
            Ok(text_result(t, Some(json!({"gaps": gaps}))))
        }
        "list_subjects" => {
            let subs = st.rt.store.list_subjects().await.map_err(|e| e.to_string())?;
            let t = subs.iter().map(|s| format!("- {} ({})", s.name, s.id)).collect::<Vec<_>>().join("\n");
            Ok(text_result(t, Some(json!({"subjects": subs}))))
        }
        "curate" => curate(st, &subject, args).await,
        "feedback" => {
            let verdict =
                s("verdict").as_deref().and_then(memory_extract::feedback::Verdict::parse).ok_or("verdict wajib: useful|wrong|stale")?;
            let id = s("id").ok_or("id wajib diisi")?;
            let o = st.rt.pipeline.feedback(&subject, &id, verdict, s("note").as_deref()).await.map_err(|e| e.to_string())?;
            Ok(text_result(format!("{} {}: {}", o.kind, o.id, o.result), Some(json!(o))))
        }
        "curate_lesson" => {
            let action = s("action").ok_or("action wajib diisi (create|approve|reject|supersede|archive|restore|edit|skill)")?;
            let strs = |k: &str| args[k].as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect::<Vec<_>>());
            if action == "create" {
                let c = memory_extract::curate::LessonCreate {
                    kind: s("kind").ok_or("kind wajib diisi")?,
                    title: s("title").ok_or("title wajib diisi")?,
                    detail: s("detail").ok_or("detail wajib diisi")?,
                    applicability: s("applicability"),
                    tags: strs("tags").unwrap_or_default(),
                    session_id: s("session_id"),
                    project: s("project"),
                    evidence_events: strs("evidence_events").unwrap_or_default(),
                };
                let l = st.rt.pipeline.create_lesson(&subject, &c).await.map_err(|e| e.to_string())?;
                let text = format!(
                    "Kandidat pelajaran ls:{} [{}] \"{}\" dibuat dan menunggu review pengguna (belum aktif).",
                    l.id,
                    l.kind.label_id(),
                    l.title
                );
                return Ok(text_result(text, Some(json!(l))));
            }
            let id = s("id").ok_or("id wajib diisi")?;
            if action == "skill" {
                let d = st.rt.pipeline.lesson_skill(&subject, id.trim_start_matches("ls:")).await.map_err(|e| e.to_string())?;
                let l = st.rt.store.get_lesson(&d.lesson_id).await.map_err(|e| e.to_string())?.ok_or("pelajaran tidak ada")?;
                let text = format!(
                    "Draf skill untuk ls:{} (belum ditulis). Tulis ke {} di akar proyek setelah pengguna setuju:\n\n{}",
                    d.lesson_id, d.rel_path, d.content
                );
                return Ok(text_result(text, Some(json!(l))));
            }
            let edit = memory_extract::curate::LessonEdit {
                action: Some(action),
                reason: s("reason"),
                title: s("title"),
                detail: s("detail"),
                kind: s("kind"),
                applicability: s("applicability"),
                tags: strs("tags"),
                replacement: s("replacement"),
                ..Default::default()
            };
            let l = st.rt.pipeline.curate_lesson(&subject, &id, &edit).await.map_err(|e| e.to_string())?;
            let state = if l.status == "archived" {
                format!("diarsipkan{}", l.archived_reason.as_deref().map(|r| format!(" ({r})")).unwrap_or_default())
            } else {
                l.status.clone()
            };
            let text = format!("Pelajaran ls:{} [{}] \"{}\" sekarang {state}.", l.id, l.kind.label_id(), l.title);
            Ok(text_result(text, Some(json!(l))))
        }
        "session_activity" => session_activity(st, &subject, args).await,
        "compact" => {
            let has_plan = args.get("plan").is_some_and(|v| !v.is_null());
            let mode = s("mode").unwrap_or_else(|| if has_plan { "apply".into() } else { "candidates".into() });
            match mode.as_str() {
                "candidates" => {
                    let c = st.rt.pipeline.compact_candidates(&subject).await.map_err(|e| e.to_string())?;
                    let mut out = format!(
                        "Kandidat pemadatan subjek '{subject}': {} klaster episode, {} grup fakta entitas, {} grup prinsip duplikat, {} review terbuka.\n",
                        c.episode_clusters.len(),
                        c.entity_fact_groups.len(),
                        c.principle_groups.len(),
                        c.open_reviews.len()
                    );
                    for (i, g) in c.principle_groups.iter().enumerate() {
                        out.push_str(&format!("\n## Prinsip Duplikat #{} (gabung: principle_merges keep_id=butir pertama)\n", i + 1));
                        for (id, st, conf, ev) in &g.principles {
                            out.push_str(&format!("- [{id}] (keyakinan {conf:.2}, {ev} bukti) {st}\n"));
                        }
                    }
                    for (i, cl) in c.episode_clusters.iter().enumerate() {
                        out.push_str(&format!("\n## Klaster Episode #{} ({})\n", i + 1, cl.reason));
                        for ep in &cl.episodes {
                            out.push_str(&format!("- [{}] ({} | {}) {}: {}\n", ep.id, ep.time, ep.source_title, ep.title, ep.summary));
                        }
                    }
                    for eg in &c.entity_fact_groups {
                        out.push_str(&format!("\n## Fakta Aktif: {} ({})\n", eg.entity_name, eg.entity_id));
                        for f in &eg.facts {
                            out.push_str(&format!(
                                "- [{}] ({}, sejak {}, {} bukti) {} {} {}\n",
                                f.id,
                                if f.category.is_empty() { "umum" } else { &f.category },
                                f.valid_from.as_deref().unwrap_or("?"),
                                f.evidence_count,
                                eg.entity_name,
                                f.predicate,
                                f.object_text
                            ));
                        }
                    }
                    if !c.open_reviews.is_empty() {
                        out.push_str("\n## Review Terbuka\n");
                        for rev in &c.open_reviews {
                            out.push_str(&format!("- [{}] ({:?}) {}\n", rev.id, rev.kind, rev.summary));
                        }
                    }
                    Ok(text_result(out, Some(json!({"mode": "candidates", "candidates": c}))))
                }
                "apply" => {
                    let plan_val = args.get("plan").cloned().unwrap_or_else(|| json!({}));
                    let plan: memory_extract::compact::CompactPlan =
                        serde_json::from_value(plan_val).map_err(|e| format!("format plan tidak valid: {e}"))?;
                    let rep = st.rt.pipeline.compact_apply(&subject, plan).await.map_err(|e| e.to_string())?;
                    let msg = format!(
                        "Pemadatan diterapkan: {} episode kanonik dibuat (dari {} episode mikro), {} fakta digabung, {} fakta ditutup, {} fakta sesaat ditolak, {} review diselesaikan, {} prinsip digabung.",
                        rep.canonical_episodes_created,
                        rep.episodes_compacted,
                        rep.facts_merged,
                        rep.facts_closed,
                        rep.facts_rejected,
                        rep.reviews_resolved,
                        rep.principles_merged
                    );
                    Ok(text_result(msg, Some(json!({"mode": "apply", "report": rep}))))
                }
                "auto" => {
                    let rep = st.rt.pipeline.compact(&subject).await.map_err(|e| e.to_string())?;
                    let msg = format!(
                        "Pemadatan otomatis selesai ({} klaster diperiksa): {} episode kanonik dibuat (dari {} episode mikro), {} fakta digabung, {} fakta ditutup, {} fakta sesaat ditolak.",
                        rep.episode_clusters,
                        rep.canonical_episodes_created,
                        rep.episodes_compacted,
                        rep.facts_merged,
                        rep.facts_closed,
                        rep.facts_rejected
                    );
                    Ok(text_result(msg, Some(json!({"mode": "auto", "report": rep}))))
                }
                other => Err(format!("mode compact tidak dikenal: {other} (gunakan 'candidates', 'apply', atau 'auto')")),
            }
        }
        other => Err(format!("tool tidak dikenal: {other}")),
    }
}

fn rpc_error(id: Value, code: i64, msg: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": msg}})
}

/// Instruksi server yang dikirim saat `initialize` (masuk ke system prompt klien).
const INSTRUCTIONS: &str = "Engram is the user's cross-tool long-term memory: coding projects, architecture decisions, \
bug root causes, work principles, and personal life. Before answering about a project or the user's past, call \
project_context (at the start of a coding task) or recall/who_is/timeline. Facts are labelled current vs past: never \
present a past fact as current. When a tool says there is no record, say so instead of guessing. Save important \
decisions and context with remember, using source='<client>:<project>'. When an item you were given turns out \
to be stale or wrong after checking the code or the user, call feedback with its ID (f:, ls:, ep:) so it is not served again.";

/// Tangani satu pesan JSON-RPC. `None` untuk notifikasi.
pub async fn handle(st: &AppState, profile: Profile, msg: Value) -> Option<Value> {
    handle_bound(st, profile, None, msg).await
}

/// Seperti [`handle`], tetapi bila `bound` diisi (token per subjek) setiap
/// `tools/call` dipaksa memakai subjek itu dan tool lintas subjek ditolak.
pub async fn handle_bound(st: &AppState, profile: Profile, bound: Option<&str>, msg: Value) -> Option<Value> {
    let id = msg.get("id").cloned();
    let method = msg["method"].as_str().unwrap_or("");
    let Some(id) = id else {
        return None; // notifikasi (notifications/initialized, dll.)
    };
    let result = match method {
        "initialize" => {
            let requested = msg["params"]["protocolVersion"].as_str().unwrap_or(PROTOCOL_VERSION);
            let version = if SUPPORTED.contains(&requested) { requested } else { PROTOCOL_VERSION };
            json!({
                "protocolVersion": version,
                "capabilities": {"tools": {"listChanged": false}},
                "serverInfo": {
                    "name": "engram",
                    "title": "Engram Memory",
                    "version": env!("CARGO_PKG_VERSION"),
                    "websiteUrl": "https://github.com/cmjcode/engram"
                },
                "instructions": INSTRUCTIONS
            })
        }
        "ping" => json!({}),
        "tools/list" => json!({"tools": tools(profile)}),
        "tools/call" => {
            let name = msg["params"]["name"].as_str().unwrap_or("");
            let mut args = msg["params"].get("arguments").cloned().unwrap_or(json!({}));
            if let Some(b) = bound {
                if name == "list_subjects" {
                    let e = format!("token ini hanya berlaku untuk subjek {b}; list_subjects tidak tersedia");
                    return Some(
                        json!({"jsonrpc": "2.0", "id": id, "result": {"content": [{"type": "text", "text": e}], "isError": true}}),
                    );
                }
                if !args.is_object() {
                    args = json!({});
                }
                args["subject"] = json!(b);
            }
            match call_tool(st, name, &args).await {
                Ok(v) => v,
                Err(e) => json!({"content": [{"type": "text", "text": e}], "isError": true}),
            }
        }
        "" => return Some(rpc_error(id, -32600, "permintaan tidak valid")),
        _ => return Some(rpc_error(id, -32601, &format!("metode tidak dikenal: {method}"))),
    };
    Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
}

/// Parameter query `POST /mcp?profile=coding`.
#[derive(Debug, Default, serde::Deserialize)]
pub struct McpQuery {
    #[serde(default)]
    pub profile: Option<String>,
}

fn bad_request(msg: &str) -> Response {
    (StatusCode::BAD_REQUEST, Json(rpc_error(Value::Null, -32600, msg))).into_response()
}

/// Streamable HTTP: `POST /mcp`. Satu pesan atau batch; respons JSON
/// (`202 Accepted` untuk notifikasi saja).
pub async fn http_handler(
    State(st): State<AppState>,
    Query(q): Query<McpQuery>,
    bound: Option<Extension<BoundSubject>>,
    Json(body): Json<Value>,
) -> Response {
    let Some(profile) = Profile::parse(q.profile.as_deref().unwrap_or("")) else {
        return bad_request("profile tidak dikenal (pakai 'full', 'coding', atau 'operon')");
    };
    let bound = bound.as_ref().map(|b| b.0.0.as_str());
    match body {
        Value::Array(items) => {
            let mut out = Vec::new();
            for m in items {
                if let Some(r) = handle_bound(&st, profile, bound, m).await {
                    out.push(r);
                }
            }
            if out.is_empty() { StatusCode::ACCEPTED.into_response() } else { Json(Value::Array(out)).into_response() }
        }
        m => match handle_bound(&st, profile, bound, m).await {
            Some(r) => Json(r).into_response(),
            None => StatusCode::ACCEPTED.into_response(),
        },
    }
}

/// Streamable HTTP: `GET /mcp` membuka stream SSE untuk pesan server→klien.
/// Server ini tidak pernah mengirim pesan sendiri, jadi stream hanya berisi
/// keep-alive; klien yang tidak meminta `text/event-stream` mendapat 405.
pub async fn http_get(headers: HeaderMap) -> Response {
    let wants_sse = headers.get(header::ACCEPT).and_then(|v| v.to_str().ok()).is_some_and(|a| a.contains("text/event-stream"));
    if !wants_sse {
        return (StatusCode::METHOD_NOT_ALLOWED, [(header::ALLOW, "POST")], "GET /mcp memerlukan Accept: text/event-stream")
            .into_response();
    }
    let stream = futures::stream::pending::<Result<Event, std::convert::Infallible>>();
    Sse::new(stream).keep_alive(KeepAlive::new().interval(Duration::from_secs(15)).text("keep-alive")).into_response()
}

/// Transport stdio: satu pesan JSON per baris di stdin/stdout. Log ke stderr.
pub async fn serve_stdio(st: AppState, profile: Profile) -> std::io::Result<()> {
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let mut out = tokio::io::stdout();
    while let Some(line) = lines.next_line().await? {
        if line.trim().is_empty() {
            continue;
        }
        let resp = match serde_json::from_str::<Value>(&line) {
            Ok(Value::Array(items)) => {
                let mut v = Vec::new();
                for m in items {
                    v.extend(handle(&st, profile, m).await);
                }
                (!v.is_empty()).then_some(Value::Array(v))
            }
            Ok(m) => handle(&st, profile, m).await,
            Err(e) => Some(rpc_error(Value::Null, -32700, &format!("JSON tidak valid: {e}"))),
        };
        if let Some(r) = resp {
            out.write_all(serde_json::to_string(&r).unwrap_or_default().as_bytes()).await?;
            out.write_all(b"\n").await?;
            out.flush().await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shrink_json_keeps_shape_and_top_items() {
        let big = "x".repeat(2_000);
        let mut v = json!({
            "mode": "search",
            "events": (0..300).map(|i| json!({"id": format!("ev{i}"), "text": big, "tags": ["a", "b"]})).collect::<Vec<_>>(),
            "found": true
        });
        assert!(shrink_json(&mut v, 10_000));
        assert!(json_len(&v) <= 10_000, "{}", json_len(&v));
        // Kunci tetap ada, tipe tetap, butir teratas (peringkat 1) bertahan.
        assert_eq!(v["mode"], "search");
        assert_eq!(v["found"], true);
        let ev = v["events"].as_array().unwrap();
        assert!(!ev.is_empty());
        assert_eq!(ev[0]["id"], "ev0");
        // Satu string raksasa di dalam array satu elemen dipendekkan, bukan dibuang.
        let mut one = json!({"items": [{"text": "y".repeat(50_000)}]});
        assert!(shrink_json(&mut one, 4_000));
        assert_eq!(one["items"].as_array().unwrap().len(), 1);
        assert!(json_len(&one) <= 4_000);
        // Yang sudah kecil tidak disentuh.
        let mut small = json!({"a": [1, 2, 3]});
        assert!(!shrink_json(&mut small, 1_000));
        assert_eq!(small, json!({"a": [1, 2, 3]}));
    }

    #[test]
    fn every_tool_declares_title_annotations_and_schemas() {
        let tools = all_tools();
        assert_eq!(tools.len(), 16);
        for t in &tools {
            let name = t["name"].as_str().unwrap();
            assert!(t["title"].as_str().is_some_and(|s| !s.is_empty()), "{name}: title");
            assert!(t["description"].as_str().is_some_and(|s| s.is_ascii()), "{name}: deskripsi harus Inggris/ASCII");
            assert_eq!(t["inputSchema"]["type"], "object", "{name}: inputSchema");
            assert_eq!(t["outputSchema"]["type"], "object", "{name}: outputSchema harus objek");
            // Subschema harus inline: tidak ada $ref/$defs/$schema yang menyulitkan validator klien.
            let dump = t["outputSchema"].to_string();
            assert!(!dump.contains("\"$ref\"") && !dump.contains("\"$defs\"") && !dump.contains("\"$schema\""), "{name}: {dump}");
            let a = &t["annotations"];
            for k in ["readOnlyHint", "destructiveHint", "idempotentHint", "openWorldHint"] {
                assert!(a[k].is_boolean(), "{name}: annotations.{k}");
            }
            assert_eq!(a["openWorldHint"], false, "{name}");
        }
        let hints = |n: &str| tools.iter().find(|t| t["name"] == n).unwrap()["annotations"].clone();
        assert_eq!(hints("recall")["readOnlyHint"], true);
        assert_eq!(hints("remember")["readOnlyHint"], false);
        assert_eq!(hints("remember")["destructiveHint"], false);
        assert_eq!(hints("compact")["destructiveHint"], true);
    }

    fn names(p: Profile) -> Vec<String> {
        tools(p).as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_string()).collect()
    }

    #[test]
    fn coding_profile_exposes_only_coding_tools_in_priority_order() {
        assert_eq!(names(Profile::Coding), CODING_TOOLS);
        assert_eq!(tools(Profile::Full).as_array().unwrap().len(), 16);
        assert_eq!(Profile::parse("coding"), Some(Profile::Coding));
        assert_eq!(Profile::parse(""), Some(Profile::Full));
        assert_eq!(Profile::parse("nope"), None);
        for p in Profile::ALL {
            assert_eq!(Profile::parse(p.id()), Some(p));
        }
    }

    #[test]
    fn operon_profile_exposes_only_tenant_safe_tools_in_priority_order() {
        assert_eq!(names(Profile::Operon), OPERON_TOOLS);
        assert_eq!(Profile::parse("operon"), Some(Profile::Operon));
        assert_eq!(Profile::parse("OPERON"), Some(Profile::Operon));
        assert_eq!(Profile::Operon.id(), "operon");
        for t in ["family_tree", "compact", "curate", "feedback", "memory_gaps", "list_subjects", "persona_context"] {
            assert!(!Profile::Operon.includes(t), "{t} tidak boleh ada di profil operon");
        }
        for t in OPERON_TOOLS {
            assert!(Profile::Full.includes(t) && Profile::Operon.includes(t), "{t}");
        }
    }

    #[test]
    fn protocol_versions() {
        assert_eq!(PROTOCOL_VERSION, "2026-07-28");
        for v in ["2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25", "2026-07-28"] {
            assert!(SUPPORTED.contains(&v), "{v}");
        }
    }
}
