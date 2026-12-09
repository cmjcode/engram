//! Pembaca session store milik client agent: sesi dari client yang tidak punya hook engram
//! tetap masuk, termasuk sesi lama.
//!
//! Tiap pembaca mengubah format client menjadi [`ParsedSession`]; [`sync_sessions`] lalu
//! memasukkannya lewat jalur yang sama dengan hook (`session_init`, `record_tool_use`,
//! `summarize_turn`), jadi tidak ada jalur ingest kedua.
//!
//! Format session store berubah antarversi client. Pembaca hanya ditambahkan setelah
//! formatnya dicek terhadap berkas nyata dan contohnya disimpan sebagai fixture di
//! `tests/fixtures/<client>/`. Berkas yang tidak terurai dilewati, bukan menggagalkan job.

pub mod codex;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use memory_core::trace::TokenUsage;
use memory_extract::Pipeline;
use memory_extract::session::{SessionInit, ToolUseIn, TurnEnd};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::Result;

/// Sesi yang berubah dalam rentang ini dianggap masih ditulis client dan ditunda.
pub const QUIET_PERIOD: Duration = Duration::from_secs(120);
/// Batas giliran yang diimpor per putaran (tiap giliran memicu ekstraksi LLM).
pub const DEFAULT_MAX_TURNS: usize = 200;
const STATE_FILE: &str = "session_sync.json";

#[derive(Debug, Clone)]
pub struct StoredSession {
    pub path: PathBuf,
    pub modified: SystemTime,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct StoredTool {
    pub id: Option<String>,
    pub name: String,
    pub input: Value,
    pub response: Value,
    pub failed: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct StoredTurn {
    pub prompt: String,
    pub tools: Vec<StoredTool>,
    pub assistant: Option<String>,
    pub files_modified: Vec<String>,
    pub usage: Option<TokenUsage>,
    /// Client menandai giliran ini selesai. Giliran yang belum selesai tidak diimpor.
    pub complete: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ParsedSession {
    pub id: String,
    pub cwd: Option<String>,
    pub turns: Vec<StoredTurn>,
}

pub trait SessionStoreReader: Send + Sync {
    /// Nama client seperti yang dipakai hook (`codex`, ...).
    fn client(&self) -> &'static str;
    /// Berkas sesi yang berubah sejak `since`, terlama dulu.
    fn discover(&self, since: Option<SystemTime>) -> Vec<StoredSession>;
    fn read(&self, s: &StoredSession) -> std::result::Result<ParsedSession, String>;
}

/// Pembaca yang tersedia. Hanya client yang formatnya sudah diverifikasi.
pub fn readers(home: &Path) -> Vec<Box<dyn SessionStoreReader>> {
    vec![Box::new(codex::CodexReader::new(home.join(".codex").join("sessions")))]
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SyncOpts {
    /// Hanya client ini.
    #[serde(default)]
    pub client: Option<String>,
    /// Hanya sesi yang berubah sejak tanggal ini (YYYY-MM-DD).
    #[serde(default)]
    pub since: Option<String>,
    /// Hanya hitung, tanpa mengimpor.
    #[serde(default)]
    pub dry_run: bool,
    /// Batas giliran per putaran (0 = [`DEFAULT_MAX_TURNS`]).
    #[serde(default)]
    pub max_turns: usize,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ClientSyncReport {
    pub client: String,
    /// Sesi yang punya giliran baru.
    pub sessions: u32,
    /// Giliran baru (diimpor, atau akan diimpor pada `dry_run`).
    pub turns: u32,
    /// Sesi yang dilewati (sudah ditangkap hook, masih ditulis, atau tidak terurai).
    pub skipped: u32,
    #[serde(default)]
    pub note: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SessionSyncReport {
    pub dry_run: bool,
    pub clients: Vec<ClientSyncReport>,
    pub sessions: u32,
    pub turns: u32,
    pub skipped: u32,
    /// Masih ada giliran yang belum diimpor karena batas per putaran tercapai.
    pub more: bool,
}

/// Jumlah giliran yang sudah diimpor per sesi (`<client>:<id sesi>`). Disimpan sebagai
/// berkas di vault, bukan di database.
fn load_state(vault_root: &Path) -> BTreeMap<String, usize> {
    std::fs::read(vault_root.join(STATE_FILE)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn save_state(vault_root: &Path, state: &BTreeMap<String, usize>) -> std::io::Result<()> {
    let tmp = vault_root.join(format!("{STATE_FILE}.tmp"));
    std::fs::write(&tmp, serde_json::to_vec_pretty(state).unwrap_or_default())?;
    std::fs::rename(tmp, vault_root.join(STATE_FILE))
}

fn parse_since(s: &str) -> std::result::Result<SystemTime, String> {
    let d = chrono::NaiveDate::parse_from_str(s.trim(), "%Y-%m-%d").map_err(|_| format!("tanggal tidak valid (YYYY-MM-DD): {s}"))?;
    let secs = d.and_hms_opt(0, 0, 0).map(|t| t.and_utc().timestamp()).unwrap_or(0).max(0) as u64;
    Ok(SystemTime::UNIX_EPOCH + Duration::from_secs(secs))
}

/// Impor giliran baru dari session store. Idempoten: giliran yang sudah diimpor dicatat
/// per sesi, jadi membaca ulang berkas yang sama tidak menambah apa pun. Sesi yang sudah
/// ditangkap hook dilewati seluruhnya (hook lebih lengkap).
pub async fn sync_sessions(
    pipeline: &Pipeline,
    vault_root: &Path,
    subject: &str,
    readers: &[Box<dyn SessionStoreReader>],
    opts: &SyncOpts,
) -> Result<SessionSyncReport> {
    let since = match opts.since.as_deref().filter(|s| !s.trim().is_empty()) {
        Some(s) => Some(parse_since(s).map_err(crate::ImportError::Parse)?),
        None => None,
    };
    let want = opts.client.as_deref().map(|c| c.trim().to_ascii_lowercase()).filter(|c| !c.is_empty());
    if let Some(w) = &want
        && !readers.iter().any(|r| r.client() == w)
    {
        return Err(crate::ImportError::Unsupported(format!(
            "belum ada pembaca session store untuk client '{w}' (tersedia: {})",
            readers.iter().map(|r| r.client()).collect::<Vec<_>>().join(", ")
        )));
    }
    let mut budget = if opts.max_turns == 0 { DEFAULT_MAX_TURNS } else { opts.max_turns };
    let mut state = load_state(vault_root);
    let mut report = SessionSyncReport { dry_run: opts.dry_run, ..Default::default() };
    let now = SystemTime::now();
    for r in readers.iter().filter(|r| want.as_deref().is_none_or(|w| r.client() == w)) {
        let mut cr = ClientSyncReport { client: r.client().to_string(), ..Default::default() };
        let (mut by_hook, mut busy, mut broken) = (0u32, 0u32, 0u32);
        for stored in r.discover(since) {
            if now.duration_since(stored.modified).is_ok_and(|d| d < QUIET_PERIOD) {
                busy += 1;
                continue;
            }
            let parsed = match r.read(&stored) {
                Ok(p) => p,
                Err(e) => {
                    tracing::warn!(client = r.client(), path = %stored.path.display(), error = %e, "sesi tidak terurai; dilewati");
                    broken += 1;
                    continue;
                }
            };
            let sid = memory_extract::session::clean_session_id(&parsed.id);
            let key = format!("{}:{sid}", r.client());
            let done = state.get(&key).copied().unwrap_or(0);
            if let Some(existing) = pipeline.store.get_session(&sid).await?
                && existing.capture != "poll"
            {
                by_hook += 1;
                continue;
            }
            let fresh: Vec<&StoredTurn> = parsed.turns.iter().filter(|t| t.complete).skip(done).collect();
            if fresh.is_empty() {
                continue;
            }
            if budget == 0 {
                report.more = true;
                continue;
            }
            cr.sessions += 1;
            let project = parsed.cwd.as_deref().and_then(|c| memory_core::project::detect_project(Path::new(c))).map(|p| p.name);
            let mut imported = 0usize;
            for t in fresh {
                if budget == 0 {
                    report.more = true;
                    break;
                }
                budget -= 1;
                cr.turns += 1;
                if opts.dry_run {
                    continue;
                }
                let base = |prompt: &str| SessionInit {
                    session_id: sid.clone(),
                    client: r.client().to_string(),
                    project: project.clone(),
                    cwd: parsed.cwd.clone(),
                    worktree: None,
                    prompt: prompt.to_string(),
                };
                let mut session = pipeline.session_init(subject, base(&t.prompt)).await?;
                if session.capture != "poll" {
                    session.capture = "poll".into();
                    pipeline.store.put_session(&session).await?;
                }
                for tool in &t.tools {
                    pipeline
                        .record_tool_use(
                            subject,
                            ToolUseIn {
                                session_id: sid.clone(),
                                client: r.client().to_string(),
                                project: project.clone(),
                                cwd: parsed.cwd.clone(),
                                tool_use_id: tool.id.clone(),
                                tool_name: tool.name.clone(),
                                tool_input: tool.input.clone(),
                                tool_response: tool.response.clone(),
                                failed: tool.failed,
                            },
                        )
                        .await?;
                }
                pipeline
                    .summarize_turn(
                        subject,
                        TurnEnd {
                            session_id: sid.clone(),
                            client: r.client().to_string(),
                            project: project.clone(),
                            cwd: parsed.cwd.clone(),
                            assistant_text: t.assistant.clone(),
                            user_text: Some(t.prompt.clone()),
                            reason: "turn".into(),
                            files_read: vec![],
                            files_modified: t.files_modified.clone(),
                            usage: t.usage.clone(),
                        },
                    )
                    .await?;
                imported += 1;
                // Catat per giliran: bila proses terhenti, giliran ini tidak diimpor ulang.
                state.insert(key.clone(), done + imported);
                save_state(vault_root, &state)?;
            }
        }
        cr.skipped = by_hook + busy + broken;
        let mut notes = Vec::new();
        for (n, label) in [(by_hook, "sudah ditangkap hook"), (busy, "masih ditulis client"), (broken, "tidak terurai")] {
            if n > 0 {
                notes.push(format!("{n} sesi {label}"));
            }
        }
        cr.note = notes.join(", ");
        report.sessions += cr.sessions;
        report.turns += cr.turns;
        report.skipped += cr.skipped;
        report.clients.push(cr);
    }
    Ok(report)
}
