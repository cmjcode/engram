//! Perintah seputar sesi agent: `engram sessions`, `lessons`, `handoff`, `skills`.
//!
//! Semuanya berbicara ke API HTTP. Bila server/aplikasi engram sedang berjalan, server itu
//! yang dipakai (ia memegang kunci database). Bila tidak, vault dibuka di proses ini dan
//! API yang sama dilayani di port sementara, sehingga hanya ada satu jalur kode.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use clap::Subcommand;
use serde_json::{Value, json};

use memory_core::model::Session;
use memory_extract::handoff::{ResumePlan, resume_plan};
use memory_jobs::Runtime;
use memory_server::skills;

#[derive(Subcommand)]
pub enum SessionsCmd {
    /// Daftar sesi agent yang terekam.
    List {
        #[arg(long)]
        project: Option<String>,
        #[arg(long)]
        client: Option<String>,
        #[arg(long, default_value_t = 30)]
        limit: usize,
    },
    /// Ringkasan satu sesi: berkas diubah, kegagalan, MCP, token. `--events` menampilkan event-nya.
    Show {
        id: String,
        #[arg(long)]
        events: bool,
        /// Hanya event gagal (dengan `--events`).
        #[arg(long)]
        failed: bool,
        /// Jenis event dipisah koma: prompt,assistant,tool_call,command,file_edit,file_read,mcp,usage,error,handoff.
        #[arg(long)]
        kinds: Option<String>,
    },
    /// Ekspor event sesi sebagai JSONL (skema `engram.session_event.v1`), teks sudah diredaksi.
    Export {
        /// Berkas keluaran (bawaan: stdout).
        #[arg(long, short)]
        out: Option<PathBuf>,
        #[arg(long)]
        project: Option<String>,
        #[arg(long)]
        client: Option<String>,
        #[arg(long)]
        session: Option<String>,
        /// Tanggal awal (YYYY-MM-DD).
        #[arg(long)]
        from: Option<String>,
        /// Tanggal akhir (YYYY-MM-DD).
        #[arg(long)]
        to: Option<String>,
        #[arg(long)]
        kinds: Option<String>,
        #[arg(long)]
        failed: bool,
    },
    /// Impor sesi dari penyimpanan sesi client yang tidak punya hook engram (Codex, dll.).
    Sync {
        /// Hanya client ini.
        #[arg(long)]
        client: Option<String>,
        /// Hanya sesi yang berubah sejak tanggal ini (YYYY-MM-DD).
        #[arg(long)]
        since: Option<String>,
        /// Hanya hitung sesi dan giliran yang akan diimpor (tiap giliran memicu ekstraksi LLM).
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Subcommand)]
pub enum LessonsCmd {
    /// Daftar pelajaran. Hanya yang berstatus `active` yang sampai ke agent.
    List {
        /// candidate | active | archived | promoted | rejected | superseded
        #[arg(long)]
        status: Option<String>,
        #[arg(long)]
        kind: Option<String>,
        #[arg(long)]
        project: Option<String>,
        #[arg(long, short)]
        query: Option<String>,
        #[arg(long, default_value_t = 50)]
        limit: usize,
    },
    Show {
        id: String,
    },
    /// Tulis kandidat pelajaran (masuk antrean review, belum aktif).
    Create {
        /// convention | correction | pitfall | discovery | workflow | debugging_pattern
        #[arg(long)]
        kind: String,
        #[arg(long)]
        title: String,
        #[arg(long)]
        detail: String,
        /// Kapan berlaku: perintah, path, atau pesan galat pemicunya.
        #[arg(long)]
        applicability: Option<String>,
        #[arg(long = "tag")]
        tags: Vec<String>,
        /// Sesi sumber pelajaran.
        #[arg(long)]
        session: Option<String>,
        #[arg(long)]
        project: Option<String>,
        /// ID event bukti (`ev:...`), boleh diulang.
        #[arg(long = "evidence")]
        evidence: Vec<String>,
    },
    /// Setujui kandidat: pelajaran menjadi aktif dan terlihat oleh agent.
    Approve {
        id: String,
    },
    /// Tolak pelajaran; tidak akan dihidupkan lagi oleh ekstraksi.
    Reject {
        id: String,
        #[arg(long)]
        reason: Option<String>,
    },
    /// Gantikan pelajaran dengan pelajaran aktif lain.
    Supersede {
        id: String,
        /// ID pelajaran pengganti.
        #[arg(long)]
        by: String,
        #[arg(long)]
        reason: Option<String>,
    },
    /// Nilai kandidat dengan model ringan lalu terapkan gerbang `[lessons]`.
    Evaluate {
        /// Satu pelajaran; kosong = semua kandidat yang belum dinilai.
        id: Option<String>,
        #[arg(long)]
        session: Option<String>,
        #[arg(long, default_value_t = 20)]
        limit: usize,
        /// Hanya tampilkan jumlah kandidat dan perkiraan token, tanpa memanggil LLM.
        #[arg(long)]
        dry_run: bool,
    },
    /// Tulis pelajaran aktif sebagai `.agents/skills/<nama>/SKILL.md` di akar proyek.
    Promote {
        id: String,
        /// Tampilkan isi berkas tanpa menulis.
        #[arg(long)]
        preview: bool,
        /// Timpa berkas yang sudah ada.
        #[arg(long)]
        force: bool,
        /// Akar proyek (bawaan: folder kerja sekarang).
        #[arg(long)]
        root: Option<PathBuf>,
        /// Salin juga ke `.claude/skills/`.
        #[arg(long)]
        claude: bool,
    },
}

#[derive(Subcommand)]
pub enum HandoffCmd {
    /// Sesi terakhir yang bisa dilanjutkan.
    List {
        #[arg(long)]
        project: Option<String>,
        #[arg(long, default_value_t = 15)]
        limit: usize,
    },
    /// Cetak brief handoff sebuah sesi (sudah diredaksi).
    Export {
        id: String,
        #[arg(long, short)]
        out: Option<PathBuf>,
    },
    /// Lanjutkan sebuah sesi di client yang sama atau client lain.
    Resume {
        id: String,
        /// Client tujuan (bawaan: client sesi asal).
        #[arg(long)]
        to: Option<String>,
        /// Paksa sesi baru dari brief walau client-nya sama.
        #[arg(long)]
        new: bool,
        /// Jangan minta konfirmasi sebelum menjalankan client.
        #[arg(long, short)]
        yes: bool,
        /// Hanya cetak perintahnya.
        #[arg(long)]
        print: bool,
    },
}

#[derive(Subcommand)]
pub enum SkillsCmd {
    /// Pasang atau perbarui skill bawaan engram.
    Install {
        /// Folder skill tujuan (bawaan: ~/.agents/skills dan ~/.claude/skills).
        #[arg(long)]
        dir: Option<PathBuf>,
        /// Timpa juga berkas yang sudah diubah tangan.
        #[arg(long)]
        force: bool,
    },
    Uninstall {
        #[arg(long)]
        dir: Option<PathBuf>,
        /// Hapus juga berkas yang sudah diubah tangan.
        #[arg(long)]
        force: bool,
    },
    Status {
        #[arg(long)]
        dir: Option<PathBuf>,
    },
}

/// Sambungan ke API engram: server yang berjalan, atau vault yang dibuka di proses ini.
pub struct Api {
    base: String,
    token: Option<String>,
    http: reqwest::Client,
    pub subject: String,
    /// Menjaga server sementara tetap hidup selama perintah berjalan.
    _local: Option<(Runtime, tokio::sync::watch::Sender<bool>)>,
}

/// Enkode satu segmen path URL.
fn seg(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char)
        } else {
            out.push_str(&format!("%{b:02X}"))
        }
    }
    out
}

fn lesson_id(id: &str) -> &str {
    id.trim().trim_start_matches("ls:")
}

impl Api {
    pub async fn connect(config: &Path, subject: Option<&str>) -> Result<Api> {
        let cfg = crate::load_config(config)?;
        let subject = subject.map(str::to_string).unwrap_or_else(|| cfg.vault.default_subject.clone());
        let http = reqwest::Client::builder().connect_timeout(Duration::from_millis(600)).build()?;
        let (base, token) = crate::hook::server(config);
        let alive =
            http.get(format!("{base}/api/health")).timeout(Duration::from_millis(1500)).send().await.is_ok_and(|r| r.status().is_success());
        if alive {
            return Ok(Api { base, token, http, subject, _local: None });
        }
        let rt = Runtime::open(cfg).await.context("server engram tidak berjalan dan vault tidak bisa dibuka langsung")?;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let (tx, rx) = tokio::sync::watch::channel(false);
        let state = memory_server::AppState::embedded(rt.clone(), crate::importer(&rt));
        tokio::spawn(async move {
            let _ = memory_server::serve_listener(state, listener, rx).await;
        });
        Ok(Api { base, token: None, http, subject, _local: Some((rt, tx)) })
    }

    async fn send(&self, method: reqwest::Method, path: &str, query: &[(&str, String)], body: Option<&Value>) -> Result<reqwest::Response> {
        let mut req = self.http.request(method, format!("{}{path}", self.base)).timeout(Duration::from_secs(600)).query(query);
        if let Some(t) = &self.token {
            req = req.bearer_auth(t);
        }
        if let Some(b) = body {
            req = req.json(b);
        }
        let r = req.send().await.context("menghubungi API engram")?;
        let status = r.status();
        if status.is_success() {
            return Ok(r);
        }
        let text = r.text().await.unwrap_or_default();
        let msg = serde_json::from_str::<Value>(&text).ok().and_then(|v| v["error"].as_str().map(str::to_string)).unwrap_or(text);
        if (status == reqwest::StatusCode::NOT_FOUND || status == reqwest::StatusCode::METHOD_NOT_ALLOWED) && msg.trim().is_empty() {
            bail!(
                "server engram yang sedang berjalan belum mengenal perintah ini; jalankan ulang server atau aplikasi engram (versi lama masih aktif)"
            );
        }
        bail!("{msg}")
    }

    async fn get(&self, path: &str, query: &[(&str, String)]) -> Result<Value> {
        Ok(self.send(reqwest::Method::GET, path, query, None).await?.json().await?)
    }

    async fn post(&self, path: &str, body: Value) -> Result<Value> {
        Ok(self.send(reqwest::Method::POST, path, &[], Some(&body)).await?.json().await?)
    }

    fn subj(&self, rest: &str) -> String {
        format!("/api/subjects/{}/{rest}", seg(&self.subject))
    }
}

fn opt(q: &mut Vec<(&'static str, String)>, k: &'static str, v: &Option<String>) {
    if let Some(v) = v.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
        q.push((k, v.to_string()));
    }
}

fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or("")
}

fn n(v: &Value, k: &str) -> u64 {
    v[k].as_u64().unwrap_or(0)
}

fn one_line(t: &str, max: usize) -> String {
    let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
    if t.chars().count() > max { format!("{}...", t.chars().take(max.saturating_sub(3)).collect::<String>()) } else { t }
}

fn when(ts: &str) -> String {
    ts.get(..16).unwrap_or(ts).replace('T', " ")
}

fn out(as_json: bool, v: &Value, human: impl FnOnce() -> String) {
    if as_json {
        println!("{}", serde_json::to_string_pretty(v).unwrap_or_default());
    } else {
        println!("{}", human());
    }
}

fn session_line(v: &Value) -> String {
    let tokens = n(v, "input_tokens") + n(v, "output_tokens");
    format!(
        "{}\t{}\t{}\t{}\t{} giliran, {} perintah ({} gagal){}",
        s(v, "id"),
        s(v, "client"),
        if s(v, "project").is_empty() { "-" } else { s(v, "project") },
        when(s(v, "last_activity_at")),
        n(v, "prompt_counter"),
        n(v, "commands"),
        n(v, "failures"),
        if tokens > 0 { format!(", {tokens} token") } else { String::new() }
    )
}

fn event_line(e: &Value) -> String {
    let fail = match (e["failed"].as_bool().unwrap_or(false) || s(e, "kind") == "error", e["exit_code"].as_i64()) {
        (true, Some(c)) => format!(" GAGAL(exit {c})"),
        (true, None) => " GAGAL".to_string(),
        _ => String::new(),
    };
    format!("{} | {} | {}{fail} | {}", s(e, "id"), when(s(e, "at")), s(e, "kind"), one_line(s(e, "summary"), 160))
}

fn lesson_line(l: &Value) -> String {
    let score = l["eval"]["score"].as_f64().map(|x| format!(" skor {x:.2}")).unwrap_or_default();
    format!(
        "ls:{}\t[{}/{}{score}]\t{}\t{}",
        s(l, "id"),
        s(l, "status"),
        s(l, "kind"),
        if s(l, "project").is_empty() { "-" } else { s(l, "project") },
        one_line(s(l, "title"), 110)
    )
}

fn lesson_detail(l: &Value) -> String {
    let mut t = format!("{}\n\n{}\n", lesson_line(l), s(l, "detail"));
    if !s(l, "applicability").is_empty() {
        t.push_str(&format!("\nBerlaku saat: {}\n", s(l, "applicability")));
    }
    if let Some(tags) = l["tags"].as_array().filter(|a| !a.is_empty()) {
        t.push_str(&format!("Tag: {}\n", tags.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", ")));
    }
    if let Some(e) = l["eval"].as_object() {
        let f = |k: &str| e.get(k).and_then(Value::as_f64).unwrap_or(0.0);
        t.push_str(&format!(
            "Penilaian: tugas berhasil {:.2}, bisa dipakai ulang {:.2}, berdasar bukti {:.2}, skor {:.2}\n",
            f("task_success"),
            f("reusable"),
            f("grounded"),
            f("score")
        ));
    }
    for (k, label) in [
        ("source_session", "Sesi sumber"),
        ("review_note", "Catatan review"),
        ("superseded_by", "Digantikan oleh"),
        ("skill_path", "Skill"),
        ("archived_reason", "Alasan arsip"),
    ] {
        if !s(l, k).is_empty() {
            t.push_str(&format!("{label}: {}\n", s(l, k)));
        }
    }
    t.trim_end().to_string()
}

pub async fn sessions(config: &Path, subject: Option<&str>, as_json: bool, cmd: SessionsCmd) -> Result<()> {
    let api = Api::connect(config, subject).await?;
    match cmd {
        SessionsCmd::List { project, client, limit } => {
            let mut q = vec![("limit", if client.is_some() { 500 } else { limit }.to_string())];
            opt(&mut q, "project", &project);
            let mut list = api.get(&api.subj("sessions"), &q).await?.as_array().cloned().unwrap_or_default();
            if let Some(c) = client.as_deref().map(str::to_ascii_lowercase) {
                list.retain(|v| s(v, "client").eq_ignore_ascii_case(&c));
            }
            list.truncate(limit);
            let v = Value::Array(list);
            out(as_json, &v, || {
                let a = v.as_array().map(Vec::as_slice).unwrap_or_default();
                if a.is_empty() {
                    "Belum ada sesi agent yang terekam.".into()
                } else {
                    a.iter().map(session_line).collect::<Vec<_>>().join("\n")
                }
            });
        }
        SessionsCmd::Show { id, events, failed, kinds } => {
            let sum = api.get(&format!("/api/sessions/{}/summary", seg(&id)), &[]).await?;
            let evs = if events || failed || kinds.is_some() {
                let mut q = Vec::new();
                opt(&mut q, "kinds", &kinds);
                if failed {
                    q.push(("failed", "true".into()));
                }
                Some(api.get(&format!("/api/sessions/{}/events", seg(&id)), &q).await?["events"].clone())
            } else {
                None
            };
            let v = json!({"summary": sum, "events": evs});
            out(as_json, &v, || {
                let mut t = session_line(&sum["session"]);
                if sum["usage_reported"].as_bool() == Some(true) {
                    let u = &sum["usage"];
                    t.push_str(&format!(
                        "\nToken: masuk {}, keluar {}, cache baca {}, cache tulis {}",
                        n(u, "input_tokens"),
                        n(u, "output_tokens"),
                        n(u, "cache_read_tokens"),
                        n(u, "cache_write_tokens")
                    ));
                } else {
                    t.push_str("\nToken: tidak dilaporkan client ini");
                }
                if !s(&sum, "first_prompt").is_empty() {
                    t.push_str(&format!("\nPermintaan awal: {}", one_line(s(&sum, "first_prompt"), 300)));
                }
                let arr = |k: &str| sum[k].as_array().cloned().unwrap_or_default();
                if !arr("files_modified").is_empty() {
                    t.push_str("\n\nBerkas diubah:");
                    for f in arr("files_modified") {
                        t.push_str(&format!("\n  {} ({}x)", s(&f, "path"), n(&f, "edits")));
                    }
                }
                if !arr("failures").is_empty() {
                    t.push_str("\n\nKegagalan:");
                    for f in arr("failures") {
                        let outcome = match s(&f, "outcome") {
                            "succeeded" => "percobaan ulang berhasil",
                            "failed_again" => "percobaan ulang gagal lagi",
                            _ => "tidak dicoba ulang",
                        };
                        t.push_str(&format!("\n  {} | {} | {outcome}", s(&f, "event_id"), one_line(s(&f, "summary"), 140)));
                    }
                }
                if !arr("mcp").is_empty() {
                    t.push_str("\n\nMCP:");
                    for m in arr("mcp") {
                        t.push_str(&format!("\n  {}/{}: {}x ({} gagal)", s(&m, "server"), s(&m, "tool"), n(&m, "calls"), n(&m, "failed")));
                    }
                }
                if let Some(a) = evs.as_ref().and_then(Value::as_array) {
                    t.push_str(&format!("\n\nEvent ({}):", a.len()));
                    for e in a {
                        t.push_str(&format!("\n  {}", event_line(e)));
                    }
                }
                t
            });
        }
        SessionsCmd::Export { out: path, project, client, session, from, to, kinds, failed } => {
            let mut q = Vec::new();
            opt(&mut q, "project", &project);
            opt(&mut q, "client", &client);
            opt(&mut q, "session", &session);
            opt(&mut q, "from", &from);
            opt(&mut q, "to", &to);
            opt(&mut q, "kinds", &kinds);
            if failed {
                q.push(("failed", "true".into()));
            }
            let bytes = api.send(reqwest::Method::GET, &api.subj("activity/export"), &q, None).await?.bytes().await?;
            let lines = bytes.iter().filter(|b| **b == b'\n').count();
            match path {
                Some(p) => {
                    std::fs::write(&p, &bytes).with_context(|| format!("menulis {}", p.display()))?;
                    eprintln!("{lines} event ditulis ke {}", p.display());
                }
                None => std::io::stdout().write_all(&bytes)?,
            }
        }
        SessionsCmd::Sync { client, since, dry_run } => {
            let v = api.post(&api.subj("sessions/sync"), json!({"client": client, "since": since, "dry_run": dry_run})).await?;
            out(as_json, &v, || {
                let mut t = String::new();
                for c in v["clients"].as_array().into_iter().flatten() {
                    t.push_str(&format!(
                        "{}: {} sesi ditemukan, {} giliran {}{}\n",
                        s(c, "client"),
                        n(c, "sessions"),
                        n(c, "turns"),
                        if dry_run { "akan diimpor" } else { "diimpor" },
                        if s(c, "note").is_empty() { String::new() } else { format!(" ({})", s(c, "note")) }
                    ));
                }
                if dry_run {
                    t.push_str(&format!("Perkiraan panggilan LLM bila dijalankan: {} (satu ringkasan per giliran). Jalankan tanpa --dry-run untuk mengimpor.", n(&v, "turns")));
                } else {
                    t.push_str(&format!(
                        "Selesai: {} giliran dari {} sesi diimpor, {} dilewati.",
                        n(&v, "turns"),
                        n(&v, "sessions"),
                        n(&v, "skipped")
                    ));
                }
                t
            });
        }
    }
    Ok(())
}

pub async fn lessons(config: &Path, subject: Option<&str>, as_json: bool, cmd: LessonsCmd) -> Result<()> {
    let api = Api::connect(config, subject).await?;
    let act = |id: &str, action: &str| api.subj(&format!("lessons/{}/{action}", seg(lesson_id(id))));
    match cmd {
        LessonsCmd::List { status, kind, project, query, limit } => {
            let mut q = vec![("limit", limit.to_string())];
            opt(&mut q, "status", &status);
            opt(&mut q, "kind", &kind);
            opt(&mut q, "project", &project);
            opt(&mut q, "q", &query);
            let v = api.get(&api.subj("lessons"), &q).await?;
            out(as_json, &v, || {
                let a = v.as_array().map(Vec::as_slice).unwrap_or_default();
                if a.is_empty() {
                    "Tidak ada pelajaran yang cocok.".into()
                } else {
                    a.iter().map(lesson_line).collect::<Vec<_>>().join("\n")
                }
            });
        }
        LessonsCmd::Show { id } => {
            let all = api.get(&api.subj("lessons"), &[("limit", "1000".to_string())]).await?;
            let want = lesson_id(&id);
            let l = all
                .as_array()
                .into_iter()
                .flatten()
                .find(|l| s(l, "id") == want)
                .cloned()
                .with_context(|| format!("pelajaran {want} tidak ada"))?;
            out(as_json, &l, || lesson_detail(&l));
        }
        LessonsCmd::Create { kind, title, detail, applicability, tags, session, project, evidence } => {
            let body = json!({"kind": kind, "title": title, "detail": detail, "applicability": applicability, "tags": tags, "session_id": session, "project": project, "evidence_events": evidence});
            let l = api.post(&api.subj("lessons"), body).await?;
            out(as_json, &l, || format!("Kandidat dibuat (belum aktif, menunggu review):\n{}", lesson_line(&l)));
        }
        LessonsCmd::Approve { id } => {
            let v = api.post(&act(&id, "approve"), json!({})).await?;
            out(as_json, &v, || format!("Disetujui; sekarang terlihat oleh agent:\n{}", lesson_line(&v["lesson"])));
        }
        LessonsCmd::Reject { id, reason } => {
            let v = api.post(&act(&id, "reject"), json!({"reason": reason})).await?;
            out(as_json, &v, || format!("Ditolak:\n{}", lesson_line(&v["lesson"])));
        }
        LessonsCmd::Supersede { id, by, reason } => {
            let v = api.post(&act(&id, "supersede"), json!({"replacement": lesson_id(&by), "reason": reason})).await?;
            out(as_json, &v, || format!("Digantikan oleh ls:{}:\n{}", lesson_id(&by), lesson_line(&v["lesson"])));
        }
        LessonsCmd::Evaluate { id, session, limit, dry_run } => {
            let item_line = |i: &Value| {
                let e = &i["eval"];
                let score = e["score"].as_f64().map(|x| format!("skor {x:.2}")).unwrap_or_else(|| "belum dinilai".into());
                format!(
                    "ls:{}\t{}\t{score}\t~{} token\t{}{}",
                    s(i, "lesson_id"),
                    s(i, "status"),
                    n(i, "est_tokens"),
                    one_line(s(i, "title"), 90),
                    if s(i, "error").is_empty() { String::new() } else { format!("\n  galat: {}", s(i, "error")) }
                )
            };
            match id {
                Some(id) => {
                    let v = api.post(&act(&id, "evaluate"), json!({"dry_run": dry_run})).await?;
                    out(as_json, &v, || item_line(&v["eval"]));
                }
                None => {
                    let v =
                        api.post(&api.subj("lessons/evaluate"), json!({"session": session, "limit": limit, "dry_run": dry_run})).await?;
                    out(as_json, &v, || {
                        let items = v["items"].as_array().cloned().unwrap_or_default();
                        let mut t = items.iter().map(item_line).collect::<Vec<_>>().join("\n");
                        if dry_run {
                            t.push_str(&format!(
                                "\n{} kandidat akan dinilai, perkiraan ~{} token masukan. Jalankan tanpa --dry-run untuk menilai.",
                                items.len(),
                                n(&v, "est_tokens")
                            ));
                        } else {
                            t.push_str(&format!(
                                "\nDisetujui otomatis: {}, ditolak: {}, menunggu review: {}, gagal dinilai: {}.",
                                n(&v, "accepted"),
                                n(&v, "rejected"),
                                n(&v, "review"),
                                n(&v, "failed")
                            ));
                        }
                        t.trim_start().to_string()
                    });
                }
            }
        }
        LessonsCmd::Promote { id, preview, force, root, claude } => {
            if preview {
                let d = api.get(&api.subj(&format!("lessons/{}/skill", seg(lesson_id(&id)))), &[]).await?;
                out(as_json, &d, || format!("# {} (pratinjau, belum ditulis)\n\n{}", s(&d, "rel_path"), s(&d, "content")));
                return Ok(());
            }
            let root = std::path::absolute(root.unwrap_or(std::env::current_dir()?))?;
            let v = api.post(&act(&id, "promote"), json!({"root": root, "force": force, "claude_copy": claude})).await?;
            out(as_json, &v, || {
                let files = v["skill"]["written"]
                    .as_array()
                    .map(|a| a.iter().filter_map(Value::as_str).map(|p| format!("  {p}")).collect::<Vec<_>>().join("\n"))
                    .unwrap_or_default();
                format!("Skill ditulis:\n{files}\nPeriksa isinya, lalu commit bila sudah sesuai.")
            });
        }
    }
    Ok(())
}

/// Tulis brief ke `<data_dir>/handoffs/` (folder 0700, berkas 0600); tidak pernah menimpa.
fn save_brief(session_id: &str, brief: &str) -> Result<PathBuf> {
    let dir = crate::hook::data_dir().join("handoffs");
    std::fs::create_dir_all(&dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
    }
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    let safe: String = session_id.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')).take(64).collect();
    for i in 0..100 {
        let path = dir.join(if i == 0 { format!("{safe}-{stamp}.md") } else { format!("{safe}-{stamp}-{i}.md") });
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            o.mode(0o600);
        }
        match o.open(&path) {
            Ok(mut f) => {
                f.write_all(brief.as_bytes())?;
                return Ok(path);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e).with_context(|| format!("menulis {}", path.display())),
        }
    }
    bail!("tidak bisa membuat berkas brief di {}", dir.display())
}

/// Perintah siap-tempel (argumen dikutip untuk shell POSIX; hanya untuk ditampilkan).
fn shell_line(plan: &ResumePlan) -> String {
    let quote = |a: &str| {
        if !a.is_empty() && a.chars().all(|c| c.is_ascii_alphanumeric() || "-_./=:@".contains(c)) {
            a.to_string()
        } else {
            format!("'{}'", a.replace('\'', "'\\''"))
        }
    };
    let cmd = std::iter::once(plan.program.as_str()).chain(plan.args.iter().map(String::as_str)).map(quote).collect::<Vec<_>>().join(" ");
    match plan.cwd.as_deref().filter(|c| !c.is_empty()) {
        Some(c) => format!("cd {} && {cmd}", quote(c)),
        None => cmd,
    }
}

pub async fn handoff(config: &Path, subject: Option<&str>, as_json: bool, cmd: HandoffCmd) -> Result<()> {
    let api = Api::connect(config, subject).await?;
    match cmd {
        HandoffCmd::List { project, limit } => {
            let mut q = vec![("limit", limit.to_string())];
            opt(&mut q, "project", &project);
            let v = api.get(&api.subj("sessions"), &q).await?;
            out(as_json, &v, || {
                let a = v.as_array().map(Vec::as_slice).unwrap_or_default();
                if a.is_empty() {
                    return "Belum ada sesi agent yang terekam.".into();
                }
                a.iter()
                    .map(|x| {
                        let how = match memory_extract::handoff::runtime_of(s(x, "client")) {
                            Some(r) if r.resume.is_some() => "buka ulang",
                            _ => "lewat brief",
                        };
                        let from = if x["handoff_from"].is_object() {
                            format!(" <- lanjutan {} {}", s(&x["handoff_from"], "client"), s(&x["handoff_from"], "session_id"))
                        } else {
                            String::new()
                        };
                        format!("{}\t[{how}]{from}", session_line(x))
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            });
        }
        HandoffCmd::Export { id, out: path } => {
            let v = api.get(&format!("/api/sessions/{}/handoff", seg(&id)), &[]).await?;
            match path {
                Some(p) => {
                    anyhow::ensure!(!p.exists(), "{} sudah ada; pilih nama lain", p.display());
                    std::fs::write(&p, s(&v, "brief")).with_context(|| format!("menulis {}", p.display()))?;
                    eprintln!("Brief ditulis ke {}", p.display());
                }
                None if as_json => println!("{}", serde_json::to_string_pretty(&v)?),
                None => println!("{}", s(&v, "brief")),
            }
        }
        HandoffCmd::Resume { id, to, new, yes, print } => {
            let v = api.get(&format!("/api/sessions/{}/handoff", seg(&id)), &[]).await?;
            let session: Session = serde_json::from_value(v["session"].clone()).context("membaca sesi")?;
            // Rencana awal menentukan mode; berkas brief hanya ditulis bila memang dipakai.
            let probe = resume_plan(&session, to.as_deref(), new, Some(Path::new("brief.md"))).map_err(anyhow::Error::msg)?;
            let plan = if probe.mode == "brief" {
                let path = save_brief(&session.id, s(&v, "brief"))?;
                resume_plan(&session, to.as_deref(), new, Some(&path)).map_err(anyhow::Error::msg)?
            } else {
                probe
            };
            let line = shell_line(&plan);
            if as_json {
                println!("{}", serde_json::to_string_pretty(&json!({"plan": plan, "command": line}))?);
            } else {
                match plan.mode.as_str() {
                    "native" => eprintln!("Membuka ulang sesi {} di {} (konteks penuh).", session.id, plan.client),
                    _ => eprintln!("Sesi baru di {} dari brief {}.", plan.client, plan.brief_path.as_deref().unwrap_or("")),
                }
                if !plan.verified {
                    eprintln!(
                        "Perhatian: argumen untuk {} belum dicek terhadap CLI-nya. Periksa perintah di bawah sebelum menjalankan.",
                        plan.client
                    );
                }
                println!("{line}");
            }
            if print || as_json {
                return Ok(());
            }
            if !yes {
                eprint!("Jalankan sekarang? [y/N] ");
                std::io::stderr().flush().ok();
                let mut ans = String::new();
                std::io::stdin().read_line(&mut ans)?;
                if !matches!(ans.trim().to_ascii_lowercase().as_str(), "y" | "ya" | "yes") {
                    eprintln!("Dibatalkan.");
                    return Ok(());
                }
            }
            // Vault harus dilepas sebelum client berjalan: hook client itu menulis ke engram.
            drop(api);
            let mut c = std::process::Command::new(&plan.program);
            c.args(&plan.args);
            if let Some(cwd) = plan.cwd.as_deref().filter(|c| Path::new(c).is_dir()) {
                c.current_dir(cwd);
            }
            let status = c.status().with_context(|| format!("menjalankan `{}` (apakah terpasang dan ada di PATH?)", plan.program))?;
            if !status.success() {
                bail!("{} keluar dengan status {status}", plan.program);
            }
        }
    }
    Ok(())
}

pub fn skills_cmd(as_json: bool, cmd: SkillsCmd) -> Result<()> {
    let targets = |dir: Option<PathBuf>| -> Result<Vec<PathBuf>> {
        match dir {
            Some(d) => Ok(vec![std::path::absolute(d)?]),
            None => Ok(skills::default_dirs(&memory_server::install::Dirs::from_env().context("folder home pengguna tidak diketahui")?)),
        }
    };
    let list = match cmd {
        SkillsCmd::Install { dir, force } => skills::install(&targets(dir)?, force)?,
        SkillsCmd::Uninstall { dir, force } => skills::uninstall(&targets(dir)?, force)?,
        SkillsCmd::Status { dir } => skills::status(&targets(dir)?),
    };
    crate::print(as_json, &list, || {
        list.iter()
            .map(|x| {
                let state = match x.state {
                    skills::SkillState::Missing => "belum terpasang",
                    skills::SkillState::Installed => "terpasang",
                    skills::SkillState::Outdated => "versi lama",
                    skills::SkillState::Modified => "diubah tangan",
                };
                let action = match x.action.as_str() {
                    "written" => " (ditulis)",
                    "removed" => " (dihapus)",
                    "skipped" => " (dilewati; pakai --force untuk menimpa/menghapus)",
                    _ => "",
                };
                format!("{}\t{state}{action}\t{}", x.name, x.path)
            })
            .collect::<Vec<_>>()
            .join("\n")
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_segments_are_encoded() {
        assert_eq!(seg("abc-123_x.y"), "abc-123_x.y");
        assert_eq!(seg("a/b c:d"), "a%2Fb%20c%3Ad");
        assert_eq!(lesson_id(" ls:abc "), "abc");
    }

    #[test]
    fn shell_line_quotes_arguments() {
        let plan = ResumePlan {
            mode: "brief".into(),
            client: "claude-code".into(),
            program: "claude".into(),
            args: vec!["baca brief; lalu 'konfirmasi'".into()],
            cwd: Some("/repo/my app".into()),
            brief_path: None,
            verified: true,
        };
        assert_eq!(shell_line(&plan), "cd '/repo/my app' && claude 'baca brief; lalu '\\''konfirmasi'\\'''");
        let plan = ResumePlan { args: vec!["--resume".into(), "abc-1".into()], cwd: None, ..plan };
        assert_eq!(shell_line(&plan), "claude --resume abc-1");
    }
}
