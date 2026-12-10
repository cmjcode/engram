//! Aktivitas sesi agent lintas client: pencarian event mentah, ringkasan satu sesi
//! (bahan lensa UI dan brief handoff), dan ekspor JSONL.
//!
//! Event tidak pernah masuk database: sesi disaring dulu lewat tabel `session` (proyek,
//! client, rentang tanggal), lalu berkas spool sesi yang lolos dipindai. Paling banyak
//! [`MAX_SESSIONS_SCANNED`] sesi terbaru per pencarian.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use memory_core::model::Session;
use memory_core::privacy;
use memory_core::trace::{
    EventFilter, EventKind, RetryOutcome, SESSION_EVENT_SCHEMA, SessionEvent, TokenUsage, parse_event_id, retry_outcome,
};

use crate::session::clean_session_id;
use crate::{ExtractError, Pipeline, Result};

pub const MAX_SESSIONS_SCANNED: usize = 200;

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct ActivityQuery {
    /// Semua kata harus muncul di tool, ringkasan, atau teks event.
    #[serde(default)]
    pub query: Option<String>,
    #[serde(default)]
    pub project: Option<String>,
    #[serde(default)]
    pub client: Option<String>,
    /// Batasi ke satu sesi.
    #[serde(default)]
    pub session_id: Option<String>,
    /// Tanggal awal/akhir (YYYY-MM-DD, inklusif).
    #[serde(default)]
    pub from: Option<String>,
    #[serde(default)]
    pub to: Option<String>,
    #[serde(default)]
    pub kinds: Vec<EventKind>,
    #[serde(default)]
    pub failed_only: bool,
    /// Jumlah event terbanyak (0 = bawaan 50).
    #[serde(default)]
    pub limit: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct FailureInfo {
    pub event_id: String,
    pub prompt_number: u32,
    #[serde(default)]
    pub tool: Option<String>,
    pub summary: String,
    #[serde(default)]
    pub exit_code: Option<i32>,
    /// Keluaran atau pesan galat (dipotong).
    #[serde(default)]
    pub text: Option<String>,
    /// Nasib panggilan identik berikutnya.
    pub outcome: RetryOutcome,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct FileChange {
    pub path: String,
    pub edits: u32,
    pub event_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct McpStat {
    pub server: String,
    pub tool: String,
    pub calls: u32,
    pub failed: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct TurnUsage {
    pub prompt_number: u32,
    pub usage: TokenUsage,
}

/// Ringkasan satu sesi dari event-nya.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SessionSummary {
    pub session: Session,
    pub events: usize,
    /// Jumlah event per jenis.
    pub counts: BTreeMap<String, u32>,
    pub files_modified: Vec<FileChange>,
    /// Jumlah berkas berbeda yang hanya dibaca.
    pub files_read: usize,
    pub failures: Vec<FailureInfo>,
    pub mcp: Vec<McpStat>,
    /// Total pemakaian token; `usage_reported = false` berarti client tidak melaporkannya.
    pub usage: TokenUsage,
    pub usage_reported: bool,
    pub usage_by_turn: Vec<TurnUsage>,
    #[serde(default)]
    pub first_prompt: Option<String>,
    #[serde(default)]
    pub last_prompt: Option<String>,
    #[serde(default)]
    pub last_assistant: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct ActivityFilters {
    pub clients: Vec<String>,
    pub projects: Vec<String>,
    /// Proyek urut jumlah sesi (terbanyak dulu); ejaan beda huruf besar/kecil digabung ke ejaan
    /// yang paling sering, nama ID acak dilewati.
    #[serde(default)]
    pub project_counts: Vec<(String, usize)>,
    pub sessions: usize,
    #[serde(default)]
    pub from: Option<String>,
    #[serde(default)]
    pub to: Option<String>,
    pub kinds: Vec<String>,
}

fn day(ts: &str) -> &str {
    ts.get(..10).unwrap_or(ts)
}

/// Ringkas event satu sesi (fungsi murni: tidak menyentuh disk).
pub fn summarize_events(session: &Session, events: &[SessionEvent]) -> SessionSummary {
    let mut counts: BTreeMap<String, u32> = BTreeMap::new();
    let mut files: Vec<FileChange> = Vec::new();
    let mut read: Vec<&str> = Vec::new();
    let mut failures: Vec<FailureInfo> = Vec::new();
    let mut mcp: Vec<McpStat> = Vec::new();
    let mut usage = TokenUsage::default();
    let mut by_turn: Vec<TurnUsage> = Vec::new();
    let (mut first_prompt, mut last_prompt, mut last_assistant) = (None, None, None);
    for (i, e) in events.iter().enumerate() {
        *counts.entry(e.kind.as_str().to_string()).or_default() += 1;
        match e.kind {
            EventKind::Prompt => {
                if first_prompt.is_none() {
                    first_prompt = e.text.clone();
                }
                last_prompt = e.text.clone();
            }
            EventKind::Assistant => last_assistant = e.text.clone(),
            EventKind::Usage => {
                if let Some(u) = &e.usage {
                    usage.add(u);
                    match by_turn.iter_mut().find(|t| t.prompt_number == e.prompt_number) {
                        Some(t) => t.usage.add(u),
                        None => by_turn.push(TurnUsage { prompt_number: e.prompt_number, usage: u.clone() }),
                    }
                }
            }
            _ => {}
        }
        for f in &e.files_modified {
            match files.iter_mut().find(|c| c.path == *f) {
                Some(c) => {
                    c.edits += 1;
                    c.event_ids.push(e.id.clone());
                }
                None => files.push(FileChange { path: f.clone(), edits: 1, event_ids: vec![e.id.clone()] }),
            }
        }
        for f in &e.files_read {
            if !read.contains(&f.as_str()) {
                read.push(f);
            }
        }
        if let (Some(server), Some(tool)) = (e.mcp_server.as_deref(), e.tool.as_deref()) {
            let short = tool.rsplit("__").next().unwrap_or(tool);
            let failed = u32::from(e.is_failure());
            match mcp.iter_mut().find(|m| m.server == server && m.tool == short) {
                Some(m) => {
                    m.calls += 1;
                    m.failed += failed;
                }
                None => mcp.push(McpStat { server: server.to_string(), tool: short.to_string(), calls: 1, failed }),
            }
        }
        if e.is_failure() && e.kind != EventKind::Prompt && e.kind != EventKind::Assistant {
            failures.push(FailureInfo {
                event_id: e.id.clone(),
                prompt_number: e.prompt_number,
                tool: e.tool.clone(),
                summary: e.summary.clone(),
                exit_code: e.exit_code,
                text: e.text.as_deref().map(|t| memory_core::text::truncate_chars(t, 1200)),
                outcome: if e.kind.is_tool() { retry_outcome(events, i) } else { RetryOutcome::NeverRetried },
            });
        }
    }
    let modified: Vec<&str> = files.iter().map(|f| f.path.as_str()).collect();
    let files_read = read.iter().filter(|f| !modified.contains(f)).count();
    mcp.sort_by(|a, b| a.server.cmp(&b.server).then(b.calls.cmp(&a.calls)));
    SessionSummary {
        session: session.clone(),
        events: events.len(),
        counts,
        files_modified: files,
        files_read,
        failures,
        mcp,
        usage_reported: !usage.is_empty(),
        usage,
        usage_by_turn: by_turn,
        first_prompt,
        last_prompt,
        last_assistant,
    }
}

impl Pipeline {
    /// Sesi milik subjek; galat bila tidak ada atau milik subjek lain.
    pub async fn require_session(&self, subject: &str, session_id: &str) -> Result<Session> {
        let sid = clean_session_id(session_id);
        self.store
            .get_session(&sid)
            .await?
            .filter(|s| s.subject == subject)
            .ok_or_else(|| ExtractError::Invalid(format!("sesi {sid} tidak ada")))
    }

    /// Sesi yang masuk cakupan pencarian, terbaru dulu.
    pub async fn sessions_in_scope(&self, subject: &str, q: &ActivityQuery) -> Result<Vec<Session>> {
        if let Some(sid) = q.session_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            return Ok(vec![self.require_session(subject, sid).await?]);
        }
        let names = match q.project.as_deref().map(str::trim).filter(|p| !p.is_empty()) {
            Some(p) => self.store.project_names(subject, p).await?,
            None => vec![],
        };
        let client = q.client.as_deref().map(|c| c.trim().to_ascii_lowercase()).filter(|c| !c.is_empty());
        let (from, to) = (q.from.as_deref().map(day), q.to.as_deref().map(day));
        let all = self.store.list_sessions(subject, &names, 2000).await?;
        Ok(all
            .into_iter()
            .filter(|s| client.as_deref().is_none_or(|c| s.client.to_ascii_lowercase() == c))
            .filter(|s| from.is_none_or(|f| day(&s.last_activity_at) >= f))
            .filter(|s| to.is_none_or(|t| day(&s.started_at) <= t))
            .take(MAX_SESSIONS_SCANNED)
            .collect())
    }

    /// Cari event sesi mentah. Sesi terbaru dulu; di dalam satu sesi urut waktu.
    pub async fn search_activity(&self, subject: &str, q: &ActivityQuery) -> Result<Vec<SessionEvent>> {
        let limit = if q.limit == 0 { 50 } else { q.limit.min(500) };
        let (from, to) = (q.from.as_deref().map(day), q.to.as_deref().map(day));
        let filter = EventFilter {
            kinds: q.kinds.clone(),
            failed_only: q.failed_only,
            query: q.query.clone(),
            limit: 0,
            text_max: 400,
            with_input: false,
        };
        let mut out: Vec<SessionEvent> = Vec::new();
        for s in self.sessions_in_scope(subject, q).await? {
            let evs = self.session_events(&s.id, Some(&s), &filter);
            out.extend(evs.into_iter().filter(|e| {
                from.is_none_or(|f| e.at.is_empty() || day(&e.at) >= f) && to.is_none_or(|t| e.at.is_empty() || day(&e.at) <= t)
            }));
            if out.len() >= limit {
                break;
            }
        }
        out.truncate(limit);
        Ok(out)
    }

    pub async fn session_summary(&self, subject: &str, session_id: &str) -> Result<SessionSummary> {
        let s = self.require_session(subject, session_id).await?;
        let events = self.session_events(&s.id, Some(&s), &EventFilter::default());
        Ok(summarize_events(&s, &events))
    }

    /// Event lengkap menurut ID (`ev:<sesi>:<prompt>:<indeks>`), urut seperti diminta.
    pub async fn events_by_ids(&self, subject: &str, ids: &[String], text_max: usize) -> Result<Vec<SessionEvent>> {
        let mut out = Vec::new();
        let mut cache: BTreeMap<String, Vec<SessionEvent>> = BTreeMap::new();
        for id in ids.iter().take(100) {
            let Some((sid, _, _)) = parse_event_id(id) else { continue };
            if !cache.contains_key(&sid) {
                let Ok(s) = self.require_session(subject, &sid).await else { continue };
                let evs = self.session_events(&s.id, Some(&s), &EventFilter { text_max, with_input: true, ..Default::default() });
                cache.insert(sid.clone(), evs);
            }
            if let Some(e) = cache.get(&sid).and_then(|evs| evs.iter().find(|e| e.id == id.trim())) {
                out.push(e.clone());
            }
        }
        Ok(out)
    }

    pub async fn activity_filters(&self, subject: &str) -> Result<ActivityFilters> {
        let all = self.store.list_sessions(subject, &[], 5000).await?;
        let mut f = ActivityFilters {
            sessions: all.len(),
            kinds: EventKind::ALL.iter().map(|k| k.as_str().to_string()).collect(),
            ..Default::default()
        };
        for s in &all {
            if !s.client.is_empty() && !f.clients.contains(&s.client) {
                f.clients.push(s.client.clone());
            }
            if let Some(p) = s.project.as_ref().filter(|p| !f.projects.contains(p)) {
                f.projects.push(p.clone());
            }
            let (a, b) = (day(&s.started_at), day(&s.last_activity_at));
            if !a.is_empty() && f.from.as_deref().is_none_or(|x| a < x) {
                f.from = Some(a.to_string());
            }
            if !b.is_empty() && f.to.as_deref().is_none_or(|x| b > x) {
                f.to = Some(b.to_string());
            }
        }
        f.clients.sort();
        f.projects.sort();
        let mut by_key: std::collections::HashMap<String, std::collections::HashMap<String, usize>> = Default::default();
        for p in all.iter().filter_map(|s| s.project.as_deref()).filter(|p| !memory_core::project::is_opaque_id(p)) {
            *by_key.entry(p.to_lowercase()).or_default().entry(p.to_string()).or_default() += 1;
        }
        let mut counts: Vec<(String, usize)> = by_key
            .into_values()
            .map(|spellings| {
                let total = spellings.values().sum();
                let name =
                    spellings.into_iter().max_by(|a, b| a.1.cmp(&b.1).then_with(|| b.0.cmp(&a.0))).map(|(n, _)| n).unwrap_or_default();
                (name, total)
            })
            .collect();
        counts.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        f.project_counts = counts;
        Ok(f)
    }

    /// Ekspor event sebagai JSONL (satu [`SessionEvent`] per baris, ditambah `schema`).
    /// Sesi terlama dulu agar berkas urut waktu. Teks diredaksi ulang dengan konfigurasi
    /// privasi saat ini. Mengembalikan jumlah baris.
    pub async fn export_events(&self, subject: &str, q: &ActivityQuery, w: &mut (dyn std::io::Write + Send)) -> Result<usize> {
        let (from, to) = (q.from.as_deref().map(day), q.to.as_deref().map(day));
        let filter = EventFilter { kinds: q.kinds.clone(), failed_only: q.failed_only, query: q.query.clone(), ..Default::default() };
        let mut sessions = self.sessions_in_scope(subject, q).await?;
        sessions.reverse();
        let mut n = 0;
        for s in sessions {
            for mut e in self.session_events(&s.id, Some(&s), &filter) {
                if from.is_some_and(|f| !e.at.is_empty() && day(&e.at) < f) || to.is_some_and(|t| !e.at.is_empty() && day(&e.at) > t) {
                    continue;
                }
                e.summary = privacy::redact(&e.summary, &self.cfg.privacy).0;
                if let Some(t) = e.text.as_mut() {
                    *t = privacy::redact(t, &self.cfg.privacy).0;
                }
                let mut v = serde_json::to_value(&e).map_err(|x| ExtractError::Invalid(x.to_string()))?;
                if let Some(m) = v.as_object_mut() {
                    m.insert("schema".into(), SESSION_EVENT_SCHEMA.into());
                }
                serde_json::to_writer(&mut *w, &v).map_err(|x| ExtractError::Invalid(x.to_string()))?;
                w.write_all(b"\n")?;
                n += 1;
            }
        }
        Ok(n)
    }
}
