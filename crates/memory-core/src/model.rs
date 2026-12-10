//! Record domain yang disimpan. Semua field opsional memakai `#[serde(default)]`
//! agar data lama tetap terbaca ketika skema berevolusi selama puluhan tahun.
//!
//! Tanggal disimpan sebagai string ISO (`YYYY-MM-DD`) dan waktu sebagai
//! RFC3339 UTC, sehingga perbandingan string di database setara dengan
//! perbandingan waktu.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::kin::{Gender, KinRelation};
use crate::time::{LifeAnchors, TimeRef};

/// Orang yang memorinya disimpan. Satu vault bisa berisi banyak subjek.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Subject {
    /// Slug, mis. "bapak".
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub anchors: LifeAnchors,
    #[serde(default)]
    pub gender: Option<Gender>,
    /// Entitas "diri" subjek di knowledge graph.
    #[serde(default)]
    pub self_entity: Option<String>,
    #[serde(default)]
    pub created_at: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    Interview,
    Memoir,
    #[default]
    Note,
    Chat,
    Lifelog,
    Email,
    Document,
    Photo,
    Audio,
    AgentConversation,
    /// Satu giliran sesi kerja agent AI (prompt pengguna + pemanggilan tool + jawaban),
    /// dari hook `engram hook`; diekstrak menjadi observasi bertipe + ringkasan sesi.
    AgentSession,
}

impl SourceKind {
    /// Sumber biografis (wawancara, memoar, catatan, percakapan agent) diperlakukan sebagai
    /// sinyal kuat; sumber volume tinggi (chat, lifelog) harus lolos skor.
    pub fn is_biographic(self) -> bool {
        matches!(
            self,
            SourceKind::Interview
                | SourceKind::Memoir
                | SourceKind::Note
                | SourceKind::Document
                | SourceKind::Audio
                | SourceKind::Photo
                | SourceKind::AgentConversation
                | SourceKind::AgentSession
        )
    }

    /// Sumber yang isinya umumnya terjadi pada tanggal sumber direkam/diamati
    /// bila teks tidak menyebut waktu masa lalu secara eksplisit.
    /// Episode mirip dari sumber ini dihitung sebagai penceritaan ulang (menaikkan `retell_count`).
    /// Dokumen (snapshot yang diimpor ulang setiap berubah) dan sesi agent (topik kerja yang berulang
    /// setiap giliran) tidak: kemiripan di sana tidak berarti pengguna menceritakan ulang.
    pub fn counts_as_retelling(self) -> bool {
        !matches!(self, SourceKind::Document | SourceKind::AgentSession)
    }

    pub fn defaults_to_observed_date(self) -> bool {
        matches!(
            self,
            SourceKind::AgentConversation
                | SourceKind::AgentSession
                | SourceKind::Document
                | SourceKind::Chat
                | SourceKind::Lifelog
                | SourceKind::Email
        )
    }

    pub fn parse(s: &str) -> Option<Self> {
        serde_json::from_value(serde_json::Value::String(s.to_lowercase())).ok()
    }

    pub fn as_str(self) -> &'static str {
        match self {
            SourceKind::Interview => "interview",
            SourceKind::Memoir => "memoir",
            SourceKind::Note => "note",
            SourceKind::Chat => "chat",
            SourceKind::Lifelog => "lifelog",
            SourceKind::Email => "email",
            SourceKind::Document => "document",
            SourceKind::Photo => "photo",
            SourceKind::Audio => "audio",
            SourceKind::AgentConversation => "agent_conversation",
            SourceKind::AgentSession => "agent_session",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "snake_case")]
pub enum SourceStatus {
    #[default]
    Pending,
    Processing,
    Done,
    /// Tidak tentang subjek atau seluruhnya noise: disimpan, tidak dipecah.
    Skipped,
    Failed,
}

/// Lapisan 0: sumber asli, immutable. File aslinya ada di `vault/sources/`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Source {
    pub id: String,
    pub subject: String,
    pub kind: SourceKind,
    #[serde(default)]
    pub title: String,
    /// Path relatif terhadap root vault.
    pub path: String,
    /// blake3 hex dari teks yang diekstrak (kunci idempoten).
    pub hash: String,
    #[serde(default)]
    pub original_name: Option<String>,
    #[serde(default)]
    pub languages: Vec<String>,
    #[serde(default)]
    pub chars: u64,
    #[serde(default)]
    pub status: SourceStatus,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub batch_id: Option<String>,
    /// Kapan isi sumber terjadi (bila diketahui adapter), ISO date.
    #[serde(default)]
    pub occurred_from: Option<String>,
    #[serde(default)]
    pub occurred_to: Option<String>,
    /// Nama proyek/workspace asal sumber bila ada (mis. dari `antigravity:LLM-MEMORY`).
    #[serde(default)]
    pub project: Option<String>,
    #[serde(default)]
    pub stats: SourceStats,
    #[serde(default)]
    pub meta: serde_json::Value,
    #[serde(default)]
    pub created_at: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SourceStats {
    #[serde(default)]
    pub segments: u32,
    #[serde(default)]
    pub episodes: u32,
    #[serde(default)]
    pub stream_items: u32,
    #[serde(default)]
    pub not_about_subject: u32,
    /// Noise murni yang tidak disimpan sebagai item apa pun.
    #[serde(default)]
    pub dropped: u32,
    #[serde(default)]
    pub gray_zone: u32,
    #[serde(default)]
    pub retellings: u32,
    #[serde(default)]
    pub facts: u32,
    #[serde(default)]
    pub facts_rejected: u32,
    #[serde(default)]
    pub quarantined: u32,
}

/// Working memory: item lifelog yang belum layak jadi episode. Luruh lewat
/// decay dan TTL; sumber aslinya tetap ada.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct StreamItem {
    pub id: String,
    pub subject: String,
    pub source_id: String,
    pub text: String,
    #[serde(default)]
    pub speaker: Option<String>,
    pub importance: f32,
    #[serde(default)]
    pub back_refs: u32,
    pub created_at: String,
    pub expires_at: String,
    #[serde(default)]
    pub promoted_to: Option<String>,
    #[serde(default)]
    pub occurred_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Emotion {
    pub label: String,
    /// 0..1
    #[serde(default)]
    pub intensity: f32,
}

/// Sinyal keputusan dalam cerita: bahan Wisdom Layer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Decision {
    pub situation: String,
    pub action: String,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub quote: Option<String>,
    /// Siapa yang memutuskan: `user` (pengguna menyetujui/menginstruksikan),
    /// `assistant_executed` (agent melaporkan sudah menerapkannya dan tidak dibatalkan), atau
    /// `proposal` (baru usulan/opsi agent). Usulan tidak disimpan sebagai keputusan/pelajaran.
    /// Kosong = data lama/ekstraksi tanpa label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_by: Option<String>,
}

impl Decision {
    /// Hanya usulan/opsi dari agent, belum diputuskan.
    pub fn is_proposal(&self) -> bool {
        is_proposal_label(self.decided_by.as_deref())
    }

    /// Tindakannya hanya diagnosis ("Mengidentifikasi bahwa ...", "Menemukan akar masalah ..."),
    /// bukan pilihan tindakan. Ekstraksi lama menyimpannya sebagai keputusan; agent membacanya
    /// seolah masalah itu masih terbuka.
    pub fn is_diagnosis(&self) -> bool {
        const VERBS: &[&str] = &[
            "mengidentifikasi",
            "teridentifikasi",
            "menemukan",
            "ditemukan",
            "mendiagnosis",
            "menganalisis",
            "menganalisa",
            "menyelidiki",
            "mengamati",
            "mendeteksi",
            "identified",
            "found",
            "diagnosed",
            "investigated",
            "discovered",
        ];
        let first = crate::text::normalize(&self.action).split_whitespace().next().unwrap_or_default().to_string();
        VERBS.contains(&first.as_str())
    }
}

/// Label `decided_by` yang berarti usulan (toleran ejaan).
pub fn is_proposal_label(label: Option<&str>) -> bool {
    matches!(label.map(|s| s.trim().to_lowercase()).as_deref(), Some("proposal" | "usulan" | "suggestion" | "option" | "opsi"))
}

/// Sinyal bahwa cerita menunjukkan (polarity 1) atau membantah/meninggalkan
/// (polarity -1) suatu sifat atau nilai.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TraitSignal {
    pub label: String,
    #[serde(default)]
    pub kind: DispositionKind,
    #[serde(default = "one")]
    pub polarity: i8,
    #[serde(default)]
    pub quote: Option<String>,
}

fn one() -> i8 {
    1
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "snake_case")]
pub enum EpisodeStatus {
    #[default]
    Active,
    /// Penceritaan ulang dari episode kanonik; disembunyikan dari recall default.
    Retelling,
    Quarantined,
}

/// Lapisan 1: satu pengalaman/cerita.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Episode {
    pub id: String,
    pub subject: String,
    pub source_id: String,
    pub text: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub time: TimeRef,
    #[serde(default)]
    pub time_start: Option<String>,
    #[serde(default)]
    pub time_end: Option<String>,
    #[serde(default)]
    pub time_ongoing: bool,
    #[serde(default)]
    pub time_confidence: f32,
    #[serde(default)]
    pub importance: f32,
    #[serde(default)]
    pub emotions: Vec<Emotion>,
    #[serde(default)]
    pub languages: Vec<String>,
    #[serde(default)]
    pub life_phase: Option<String>,
    /// Proyek/workspace terkait episode ini (bila berasal dari sesi kerja/coding).
    #[serde(default)]
    pub project: Option<String>,
    #[serde(default)]
    pub speaker: Option<String>,
    #[serde(default)]
    pub status: EpisodeStatus,
    #[serde(default)]
    pub retelling_of: Option<String>,
    #[serde(default)]
    pub retell_count: u32,
    #[serde(default)]
    pub decisions: Vec<Decision>,
    #[serde(default)]
    pub quotes: Vec<String>,
    /// Sinyal sifat/nilai dari cerita ini (bahan disposisi; bukan emosi sesaat).
    #[serde(default)]
    pub trait_signals: Vec<TraitSignal>,
    #[serde(default)]
    pub entity_ids: Vec<String>,
    /// Proyek lain yang ditautkan eksplisit di teks dengan `[[Nama]]` (tanpa proyek episode
    /// itu sendiri). Dipakai untuk backlink dan graf proyek.
    #[serde(default)]
    pub links: Vec<String>,
    /// Jenis observasi untuk episode dari sesi kerja agent:
    /// `bugfix | feature | decision | refactor | discovery | change | session_summary`.
    /// Kosong untuk cerita/fakta biasa.
    #[serde(default)]
    pub obs_type: Option<String>,
    /// Tag konsep (pola, trade-off, nama fitur) untuk pengindeksan.
    #[serde(default)]
    pub concepts: Vec<String>,
    /// Berkas yang dibaca/diubah dalam observasi (relatif akar proyek bila bisa).
    #[serde(default)]
    pub files_read: Vec<String>,
    #[serde(default)]
    pub files_modified: Vec<String>,
    /// Sesi agent & nomor prompt asal observasi.
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub prompt_number: Option<u32>,
    /// Kapan diceritakan/direkam (ISO date).
    #[serde(default)]
    pub observed_at: String,
    #[serde(default)]
    pub created_at: String,
}

/// Jenis observasi yang dikenal (urutan = prioritas tampil di indeks konteks).
pub const OBS_TYPES: &[&str] = &["decision", "bugfix", "dead_end", "discovery", "feature", "refactor", "change", "session_summary"];

/// Label pendek ASCII untuk indeks konteks (tanpa emoji agar aman di semua terminal/font).
pub fn obs_type_label(t: Option<&str>) -> &'static str {
    match t.unwrap_or("") {
        "decision" => "keputusan",
        "bugfix" => "bugfix",
        // Pendekatan yang dicoba lalu ditolak/gagal: jangan diulang sesi berikutnya.
        "dead_end" => "dicoba-gagal",
        "discovery" => "temuan",
        "feature" => "fitur",
        "refactor" => "refactor",
        "change" => "perubahan",
        "session_summary" => "sesi",
        "lesson" => "pelajaran",
        _ => "cerita",
    }
}

impl Episode {
    /// Perkiraan token bila episode diambil penuh lewat `get_episodes` (karakter / 4):
    /// teks, ringkasan, keputusan, dan kutipan, ditambah ~40 token kepala (judul, proyek, konsep).
    pub fn approx_tokens(&self) -> usize {
        let decisions: usize = self
            .decisions
            .iter()
            .map(|d| d.situation.chars().count() + d.action.chars().count() + d.reason.as_deref().map_or(0, |r| r.chars().count()))
            .sum();
        let quotes: usize = self.quotes.iter().map(|q| q.chars().count()).sum();
        (self.text.chars().count() + self.summary.chars().count() + decisions + quotes) / 4 + 40
    }

    /// Tanggal episode untuk indeks dan pengurutan, sama di semua tool (hook awal sesi,
    /// `project_context`, `recall`, grup): tanggal kejadian (`time_start`), lalu tanggal rekam
    /// (`observed_at`), lalu tanggal lokal `created_at`. Episode rollup yang mencakup beberapa
    /// hari ditulis sebagai rentang (`2026-11-02..11-26`). `created_at` saja tidak dipakai karena
    /// itu waktu masuk ke vault (impor ulang/merge membuatnya jauh setelah kejadian) dan UTC.
    pub fn index_date(&self) -> String {
        let day = |s: &str| s.get(..10).filter(|d| chrono::NaiveDate::parse_from_str(d, "%Y-%m-%d").is_ok()).map(str::to_string);
        let start = self
            .time_start
            .as_deref()
            .and_then(day)
            .or_else(|| day(&self.observed_at))
            .unwrap_or_else(|| crate::time::local_day(&self.created_at));
        let Some(end) = self.time_end.as_deref().and_then(day).filter(|e| *e > start && start.len() == 10) else {
            return start;
        };
        let (sy, ey) = (&start[..4], &end[..4]);
        // Presisi tahun ("2026" disimpan 2026-01-01..2026-12-31): cukup tahunnya.
        if start.ends_with("-01-01") && end.ends_with("-12-31") {
            return if sy == ey { sy.to_string() } else { format!("{sy}–{ey}") };
        }
        if sy == ey { format!("{start}..{}", &end[5..]) } else { format!("{start}..{end}") }
    }

    /// Label waktu manusiawi dengan fallback ke `time_start`, `observed_at`, atau `created_at`
    /// bila `time` bernilai `TimeRef::Unknown`.
    pub fn time_label(&self) -> String {
        if self.time != TimeRef::Unknown {
            return self.time.label();
        }
        let fmt_iso = |s: &str| -> Option<String> {
            let d = chrono::NaiveDate::parse_from_str(s.get(..10)?, "%Y-%m-%d").ok()?;
            Some(d.format("%d-%m-%Y").to_string())
        };
        if let Some(s) = self.time_start.as_deref() {
            if let Some(e) = self.time_end.as_deref()
                && e.get(..4) != s.get(..4)
                && let (Some(sy), Some(ey)) = (s.get(..4), e.get(..4))
            {
                return format!("{sy}–{ey}");
            }
            if let Some(f) = fmt_iso(s) {
                return f;
            }
        }
        if let Some(f) = fmt_iso(&self.observed_at) {
            return f;
        }
        if let Some(f) = fmt_iso(&self.created_at) {
            return f;
        }
        self.time.label()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "snake_case")]
pub enum EntityKind {
    #[default]
    Person,
    Place,
    Org,
    /// Repositori, microservice, aplikasi, produk, atau proyek kerja.
    Project,
    /// Berkas kode, modul, package, endpoint API, tabel DB, atau fungsi.
    Component,
    /// Bahasa pemrograman, framework, library, database, CLI, atau AI tool.
    Tool,
    Event,
    Object,
    Concept,
}

impl EntityKind {
    pub fn parse(s: &str) -> Self {
        match s.trim().to_lowercase().as_str() {
            "place" | "location" | "tempat" | "lokasi" | "kota" | "negara" | "city" | "country" => EntityKind::Place,
            "org" | "organization" | "organisasi" | "company" | "perusahaan" | "instansi" | "party" | "partai" | "team" | "tim" => {
                EntityKind::Org
            }
            "project" | "proyek" | "repo" | "repository" | "repositori" | "service" | "layanan" | "microservice" | "app"
            | "application" | "aplikasi" | "system" | "sistem" | "product" | "produk" | "workspace" => EntityKind::Project,
            "component" | "komponen" | "file" | "berkas" | "module" | "modul" | "crate" | "package" | "paket" | "endpoint" | "api"
            | "route" | "table" | "tabel" | "function" | "fungsi" | "struct" | "class" | "folder" | "direktori" => EntityKind::Component,
            "tool" | "alat" | "tech" | "technology" | "teknologi" | "language" | "bahasa" | "framework" | "library" | "pustaka"
            | "database" | "db" | "cli" | "ide" | "platform" | "infra" | "infrastruktur" => EntityKind::Tool,
            "event" | "peristiwa" | "kejadian" | "insiden" | "incident" | "rilis" | "release" => EntityKind::Event,
            "object" | "thing" | "benda" | "artefak" | "artifact" => EntityKind::Object,
            "concept" | "idea" | "konsep" | "pola" | "pattern" | "arsitektur" | "architecture" | "konvensi" | "convention" | "domain" => {
                EntityKind::Concept
            }
            _ => EntityKind::Person,
        }
    }

    /// Inferensi jenis entitas dari nama sebutan (mencegah path repo, microservice,
    /// atau nama berkas kode jatuh ke default `EntityKind::Person`).
    pub fn infer_from_name(name: &str) -> Option<Self> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return None;
        }
        let low = trimmed.to_lowercase();

        // Pola komponen eksplisit: "berkas X pada Y", "file X", "tabel X", "endpoint X", dll.
        const COMP_PREFIXES: &[&str] = &[
            "berkas ",
            "file ",
            "modul ",
            "module ",
            "endpoint ",
            "route ",
            "tabel ",
            "table ",
            "fungsi ",
            "function ",
            "method ",
            "struct ",
            "class ",
            "trait ",
            "enum ",
            "komponen ",
            "crate ",
            "package ",
            "folder ",
            "direktori ",
            "script ",
        ];
        if COMP_PREFIXES.iter().any(|p| low.starts_with(p)) {
            return Some(EntityKind::Component);
        }

        const PROJ_PREFIXES: &[&str] = &[
            "proyek ",
            "project ",
            "repo ",
            "repositori ",
            "repository ",
            "microservice ",
            "service ",
            "layanan ",
            "aplikasi ",
            "sistem ",
        ];
        if PROJ_PREFIXES.iter().any(|p| low.starts_with(p)) {
            return Some(EntityKind::Project);
        }

        // Pola "<sesuatu> pada <path/repo>" (mis. "total_value_formulation_test.go pada BACKEND/api-data-warehouse")
        if let Some((_, right)) = low.split_once(" pada ")
            && (right.contains('/') || right.contains('-') || right.contains('_'))
        {
            return Some(EntityKind::Component);
        }

        // Token pertama atau nama tanpa spasi yang memiliki ekstensi kode/konfigurasi
        let first_tok = low.split_whitespace().next().unwrap_or("");
        const CODE_EXTS: &[&str] = &[
            ".rs",
            ".go",
            ".py",
            ".ts",
            ".tsx",
            ".js",
            ".jsx",
            ".json",
            ".toml",
            ".yaml",
            ".yml",
            ".sql",
            ".sh",
            ".bash",
            ".zsh",
            ".md",
            ".html",
            ".css",
            ".scss",
            ".vue",
            ".svelte",
            ".java",
            ".kt",
            ".swift",
            ".c",
            ".cpp",
            ".h",
            ".hpp",
            ".proto",
            ".lock",
            ".env",
            ".dockerfile",
            ".tf",
            ".hcl",
            ".graphql",
            ".prisma",
        ];
        if CODE_EXTS.iter().any(|ext| low.ends_with(ext) || first_tok.ends_with(ext)) {
            return Some(EntityKind::Component);
        }

        // Identifier tanpa spasi (atau path "A/B")
        if !trimmed.contains(' ') {
            if low.starts_with("/api/")
                || low.starts_with("src/")
                || low.starts_with("crates/")
                || low.starts_with("apps/")
                || low.starts_with("scripts/")
                || low.starts_with("internal/")
                || low.starts_with("pkg/")
                || low.starts_with("cmd/")
            {
                return Some(EntityKind::Component);
            }
            if trimmed.contains('/') {
                // mis. "BACKEND/api-master-sensor", "FRONTEND/web-dashboard", "cmjcode/engram"
                return Some(EntityKind::Project);
            }
            if trimmed.contains('_') {
                // snake_case identifier (fungsi, tabel, berkas, variabel)
                return Some(EntityKind::Component);
            }
            if trimmed.contains('-') {
                // kebab-case repo/service (mis. "api-master-sensor", "llm-memory", "memory-extract")
                if low.starts_with("api-")
                    || low.starts_with("svc-")
                    || low.starts_with("service-")
                    || low.starts_with("app-")
                    || low.starts_with("web-")
                    || low.starts_with("fe-")
                    || low.starts_with("be-")
                    || low.starts_with("backend-")
                    || low.starts_with("frontend-")
                    || low.starts_with("llm-")
                {
                    return Some(EntityKind::Project);
                }
                return Some(EntityKind::Component);
            }
        }

        None
    }

    /// Parse `kind` dari keluaran LLM dengan fallback cerdas berdasarkan `name`.
    pub fn parse_with_name(kind_str: &str, name: &str) -> Self {
        let parsed = Self::parse(kind_str);
        if parsed == EntityKind::Person
            && let Some(inferred) = Self::infer_from_name(name)
        {
            return inferred;
        }
        parsed
    }

    pub fn is_technical(self) -> bool {
        matches!(self, EntityKind::Project | EntityKind::Component | EntityKind::Tool)
    }

    pub fn label_id(self) -> &'static str {
        match self {
            EntityKind::Person => "Orang",
            EntityKind::Place => "Tempat",
            EntityKind::Org => "Organisasi",
            EntityKind::Project => "Proyek & Layanan",
            EntityKind::Component => "Komponen & Berkas",
            EntityKind::Tool => "Tool & Teknologi",
            EntityKind::Event => "Peristiwa",
            EntityKind::Object => "Benda",
            EntityKind::Concept => "Konsep",
        }
    }

    pub fn merge_prompt_noun(self) -> &'static str {
        match self {
            EntityKind::Person => "orang",
            EntityKind::Place => "tempat",
            EntityKind::Org => "organisasi",
            EntityKind::Project => "proyek/layanan",
            EntityKind::Component => "komponen/berkas",
            EntityKind::Tool => "tool/teknologi",
            EntityKind::Event => "peristiwa",
            EntityKind::Object => "objek",
            EntityKind::Concept => "konsep",
        }
    }
}

/// Ekstrak `(client, project)` dari tag `source` berformat `<client>:<project>`
/// (mis. `"antigravity:LLM-MEMORY"` -> `(Some("antigravity"), Some("LLM-MEMORY"))`).
pub fn parse_source_tag(raw: &str) -> (Option<String>, Option<String>) {
    let s = raw.trim();
    if s.is_empty() {
        return (None, None);
    }
    if let Some((client, proj)) = s.split_once(':') {
        let c = client.trim();
        let p = proj.trim();
        ((!c.is_empty()).then(|| c.to_string()), (!p.is_empty()).then(|| p.to_string()))
    } else {
        (Some(s.to_string()), None)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "snake_case")]
pub enum EntityStatus {
    /// Baru muncul sekali / belum terkonfirmasi. Tidak dipakai untuk auto-merge.
    #[default]
    Provisional,
    Confirmed,
    /// Sudah digabung ke entitas lain (`merged_into`).
    Merged,
}

/// Lapisan 2: entitas knowledge graph.
///
/// Nama dan alias bersifat unik per subjek (dibandingkan setelah `normalize`): satu nama
/// = satu entitas. Mengganti nama ke nama milik entitas lain berarti menggabungkan keduanya.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Entity {
    pub id: String,
    pub subject: String,
    pub kind: EntityKind,
    pub name: String,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub status: EntityStatus,
    #[serde(default)]
    pub merged_into: Option<String>,
    #[serde(default)]
    pub is_self: bool,
    #[serde(default)]
    pub gender: Option<Gender>,
    #[serde(default)]
    pub mention_count: u32,
    /// Episode tempat entitas disebut (untuk syarat "bukti kedua").
    #[serde(default)]
    pub episode_ids: Vec<String>,
    #[serde(default)]
    pub created_at: String,
    /// Kapan pengguna terakhir mengedit nama/alias/jenis/deskripsi secara manual.
    /// Saat sync, field kurasi diambil dari versi dengan `curated_at` terbaru sehingga
    /// rename tidak tertimpa oleh perangkat lain yang hanya menaikkan `mention_count`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub curated_at: String,
    /// Kunci alias (sudah dinormalisasi) yang sengaja dihapus pengguna; dipakai sync
    /// agar alias itu tidak hidup lagi dari gabungan daftar milik perangkat lain.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed_aliases: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "snake_case")]
pub enum FactKind {
    /// Fakta peristiwa/atribut: "lahir di Klaten", "bekerja di Pertamina".
    #[default]
    Fact,
    /// Preferensi/afiliasi yang dinyatakan: "mendukung Partai A".
    Preference,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "snake_case")]
pub enum FactStatus {
    /// Tepercaya (bisa masih berlaku atau sudah ditutup `valid_to`).
    #[default]
    Active,
    Quarantined,
    /// Bertentangan dengan fakta lain di periode yang sama; menunggu review.
    Conflict,
    Rejected,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Evidence {
    pub episode_id: String,
    pub quote: String,
}

/// Kategori fakta yang dikenal. Disimpan di DB sebagai string snake_case ([`Self::as_str`])
/// agar data lama tetap terbaca; nilai bebas dari LLM dinormalisasi lewat
/// [`normalize_fact_category`] sebelum disimpan.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FactCategory {
    Arsitektur,
    TechStack,
    KonvensiKode,
    AturanBisnis,
    BugFix,
    Infrastruktur,
    Workflow,
    PreferensiTool,
    Proyek,
    Komponen,
    AfiliasiPolitik,
    TempatTinggal,
    Pekerjaan,
    Pendidikan,
    StatusPernikahan,
    Agama,
    Usaha,
    Kesehatan,
    Hobi,
    Kepemilikan,
    Peristiwa,
    Lainnya,
}

impl FactCategory {
    pub const ALL: [FactCategory; 22] = [
        FactCategory::Arsitektur,
        FactCategory::TechStack,
        FactCategory::KonvensiKode,
        FactCategory::AturanBisnis,
        FactCategory::BugFix,
        FactCategory::Infrastruktur,
        FactCategory::Workflow,
        FactCategory::PreferensiTool,
        FactCategory::Proyek,
        FactCategory::Komponen,
        FactCategory::AfiliasiPolitik,
        FactCategory::TempatTinggal,
        FactCategory::Pekerjaan,
        FactCategory::Pendidikan,
        FactCategory::StatusPernikahan,
        FactCategory::Agama,
        FactCategory::Usaha,
        FactCategory::Kesehatan,
        FactCategory::Hobi,
        FactCategory::Kepemilikan,
        FactCategory::Peristiwa,
        FactCategory::Lainnya,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            FactCategory::Arsitektur => "arsitektur",
            FactCategory::TechStack => "tech_stack",
            FactCategory::KonvensiKode => "konvensi_kode",
            FactCategory::AturanBisnis => "aturan_bisnis",
            FactCategory::BugFix => "bug_fix",
            FactCategory::Infrastruktur => "infrastruktur",
            FactCategory::Workflow => "workflow",
            FactCategory::PreferensiTool => "preferensi_tool",
            FactCategory::Proyek => "proyek",
            FactCategory::Komponen => "komponen",
            FactCategory::AfiliasiPolitik => "afiliasi_politik",
            FactCategory::TempatTinggal => "tempat_tinggal",
            FactCategory::Pekerjaan => "pekerjaan",
            FactCategory::Pendidikan => "pendidikan",
            FactCategory::StatusPernikahan => "status_pernikahan",
            FactCategory::Agama => "agama",
            FactCategory::Usaha => "usaha",
            FactCategory::Kesehatan => "kesehatan",
            FactCategory::Hobi => "hobi",
            FactCategory::Kepemilikan => "kepemilikan",
            FactCategory::Peristiwa => "peristiwa",
            FactCategory::Lainnya => "lainnya",
        }
    }

    /// Parse toleran: huruf kecil, spasi/tanda hubung → `_`, plus sinonim umum.
    /// `None` = tidak dikenal.
    pub fn parse(raw: &str) -> Option<Self> {
        let k: String = raw.trim().to_lowercase().chars().map(|c| if c == ' ' || c == '-' { '_' } else { c }).collect();
        if let Some(c) = Self::ALL.iter().copied().find(|c| c.as_str() == k) {
            return Some(c);
        }
        Some(match k.as_str() {
            "architecture" | "pola_arsitektur" | "desain" | "design" => FactCategory::Arsitektur,
            "teknologi" | "technology" | "stack" | "techstack" | "dependensi" | "dependency" | "library" | "framework" => {
                FactCategory::TechStack
            }
            "konvensi" | "convention" | "coding_convention" | "gaya_kode" => FactCategory::KonvensiKode,
            "aturan" | "business_rule" | "aturan_domain" | "rule" => FactCategory::AturanBisnis,
            "bug" | "bugfix" | "perbaikan_bug" | "masalah" | "issue" => FactCategory::BugFix,
            "infra" | "infrastructure" | "deployment" | "deploy" | "konfigurasi" | "config" | "configuration" => {
                FactCategory::Infrastruktur
            }
            "alur_kerja" | "proses" | "process" => FactCategory::Workflow,
            "tool" | "tools" | "preferensi" | "preference" => FactCategory::PreferensiTool,
            "project" => FactCategory::Proyek,
            "component" | "fitur" | "feature" | "modul" | "module" => FactCategory::Komponen,
            "politik" | "partai" | "political_affiliation" => FactCategory::AfiliasiPolitik,
            "domisili" | "alamat" | "residence" | "lokasi" => FactCategory::TempatTinggal,
            "job" | "karier" | "karir" | "career" | "occupation" | "profesi" => FactCategory::Pekerjaan,
            "education" | "sekolah" | "kuliah" => FactCategory::Pendidikan,
            "pernikahan" | "marriage" | "marital_status" => FactCategory::StatusPernikahan,
            "religion" | "kepercayaan" => FactCategory::Agama,
            "bisnis" | "business" => FactCategory::Usaha,
            "health" => FactCategory::Kesehatan,
            "hobby" | "minat" => FactCategory::Hobi,
            "aset" | "ownership" | "milik" => FactCategory::Kepemilikan,
            "event" | "kejadian" => FactCategory::Peristiwa,
            "other" | "umum" | "lain" => FactCategory::Lainnya,
            _ => return None,
        })
    }

    /// Kategori biografi pribadi: tidak masuk akal untuk pelaku proyek/komponen/alat.
    pub fn is_personal(self) -> bool {
        matches!(
            self,
            FactCategory::AfiliasiPolitik
                | FactCategory::StatusPernikahan
                | FactCategory::Agama
                | FactCategory::Kesehatan
                | FactCategory::TempatTinggal
                | FactCategory::Pendidikan
                | FactCategory::Hobi
        )
    }
}

/// Pengali keyakinan untuk fakta yang kategorinya tidak dikenal dan jatuh ke `lainnya`.
pub const UNKNOWN_CATEGORY_CONFIDENCE: f32 = 0.8;

/// Hasil normalisasi kategori fakta.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CategoryCheck {
    pub category: FactCategory,
    /// Pengali `confidence` (1.0 = tidak berubah).
    pub confidence_factor: f32,
    /// Kategori diganti dari jawaban LLM (bukan sekadar ejaan/sinonim): fakta tidak boleh
    /// diperlakukan saling-eksklusif, karena kelompok eksklusifnya tidak lagi sesuai.
    pub changed: bool,
}

/// Normalisasi kategori fakta dari LLM menurut daftar baku, jenis entitas pelaku, dan predikat.
///
/// - Kategori asing → `lainnya`, keyakinan × [`UNKNOWN_CATEGORY_CONFIDENCE`].
/// - Pelaku proyek/komponen/alat/organisasi dengan kategori biografi pribadi
///   ("BACKEND/ dikelola oleh X" sebagai `afiliasi_politik`) → `workflow` untuk predikat
///   pengelolaan, selain itu `lainnya`. Kategori eksklusif yang ngawur bisa menutup fakta
///   benar saat rekonsiliasi, jadi ini penting.
/// - Pelaku orang dengan `tech_stack`/`komponen` → `preferensi_tool`.
/// - Keadaan sesaat ("mengalami macet", "dideploy ke versi v0.3.0", "memiliki patch") →
///   `bug_fix` atau `peristiwa`, agar tidak tampil sebagai fakta arsitektur yang berlaku.
pub fn normalize_fact_category(raw: &str, predicate: &str, actor: EntityKind) -> CategoryCheck {
    let parsed = FactCategory::parse(raw).or_else(|| if raw.trim().is_empty() { FactCategory::parse(predicate) } else { None });
    let (mut cat, factor, mut changed) = match parsed {
        Some(c) => (c, 1.0, false),
        None => (FactCategory::Lainnya, UNKNOWN_CATEGORY_CONFIDENCE, true),
    };
    let p = format!(" {} ", predicate.trim().to_lowercase());
    let has = |ks: &[&str]| ks.iter().any(|k| p.contains(k));
    let non_person = matches!(actor, EntityKind::Project | EntityKind::Component | EntityKind::Tool | EntityKind::Org);
    let personal_ok_for_org = matches!(cat, FactCategory::TempatTinggal | FactCategory::AfiliasiPolitik);
    if non_person && cat.is_personal() && !(actor == EntityKind::Org && personal_ok_for_org) {
        cat = if has(&[" dikelola", " dikerjakan", " dikembangkan", " dimiliki", " dipelihara", " dibuat oleh"]) {
            FactCategory::Workflow
        } else {
            FactCategory::Lainnya
        };
        changed = true;
    } else if actor == EntityKind::Person && matches!(cat, FactCategory::TechStack | FactCategory::Komponen) {
        cat = FactCategory::PreferensiTool;
        changed = true;
    }
    if !matches!(cat, FactCategory::BugFix | FactCategory::Peristiwa) {
        if has(&[" mengalami ", " memiliki bug", " macet", " galat", " crash"]) {
            cat = FactCategory::BugFix;
            changed = true;
        } else if has(&[" dideploy ke versi", " deploy ke versi", " dirilis versi", " memiliki patch", " sedang "]) {
            cat = FactCategory::Peristiwa;
            changed = true;
        }
    }
    CategoryCheck { category: cat, confidence_factor: factor, changed }
}

/// Lapisan 2: fakta bitemporal. Tidak pernah dihapus atau ditimpa; fakta
/// yang berubah ditutup dengan `valid_to` dan `superseded_by`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Fact {
    pub id: String,
    pub subject: String,
    /// Entitas pelaku fakta.
    pub entity_id: String,
    pub predicate: String,
    /// Kelompok saling-eksklusif, mis. "afiliasi_politik", "pekerjaan", "tempat_tinggal".
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub object_entity: Option<String>,
    pub object_text: String,
    #[serde(default)]
    pub kind: FactKind,
    /// Hanya satu objek boleh berlaku pada satu waktu untuk (entity, category).
    #[serde(default)]
    pub exclusive: bool,
    #[serde(default)]
    pub time: TimeRef,
    /// Waktu valid (dunia nyata).
    #[serde(default)]
    pub valid_from: Option<String>,
    #[serde(default)]
    pub valid_to: Option<String>,
    #[serde(default)]
    pub ongoing: bool,
    #[serde(default)]
    pub time_confidence: f32,
    /// Waktu transaksi: kapan sistem mengetahui fakta ini.
    pub observed_at: String,
    pub confidence: f32,
    #[serde(default)]
    pub evidence: Vec<Evidence>,
    #[serde(default)]
    pub status: FactStatus,
    #[serde(default)]
    pub superseded_by: Option<String>,
    #[serde(default)]
    pub supersedes: Option<String>,
    #[serde(default)]
    pub created_at: String,
    /// Tanggal (ISO) terakhir agent/pengguna memastikan fakta ini masih benar (`feedback` useful).
    /// Ditampilkan agar agent tahu fakta mana yang perlu dicek dulu ke kode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified_at: Option<String>,
}

impl Fact {
    /// Masih berlaku sekarang (belum ditutup).
    pub fn is_current(&self) -> bool {
        self.status == FactStatus::Active && self.valid_to.is_none()
    }

    /// Berlaku pada tanggal ISO `date` (batas tidak diketahui = terbuka).
    pub fn valid_at(&self, date: &str) -> bool {
        let after_start = self.valid_from.as_deref().is_none_or(|f| f <= date);
        let before_end = self.valid_to.as_deref().is_none_or(|t| t >= date);
        after_start && before_end
    }

    pub fn statement(&self, entity_name: &str) -> String {
        // Ekstraksi sering mengulang kata di sambungan predikat/objek: predikat "mengubah
        // perilaku recall" + objek "recall dengan project ..." menjadi "recall recall".
        let s = join_without_seam_repeat(entity_name, &self.predicate);
        join_without_seam_repeat(&s, &self.object_text)
    }
}

/// `a + " " + b`, tanpa mengulang kata terakhir `a` bila `b` diawali kata yang sama.
fn join_without_seam_repeat(a: &str, b: &str) -> String {
    let (a, b) = (a.trim_end(), b.trim_start());
    if a.is_empty() || b.is_empty() {
        return format!("{a}{b}");
    }
    let last = a.rsplit(char::is_whitespace).next().unwrap_or("");
    let first = b.split(char::is_whitespace).next().unwrap_or("");
    if !last.is_empty() && last.eq_ignore_ascii_case(first) {
        let rest = b[first.len()..].trim_start();
        return if rest.is_empty() { a.to_string() } else { format!("{a} {rest}") };
    }
    format!("{a} {b}")
}

/// Edge kekerabatan: `from` adalah `relation` dari `to`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Kin {
    pub id: String,
    pub subject: String,
    pub from: String,
    pub to: String,
    pub relation: KinRelation,
    #[serde(default)]
    pub gender: Option<Gender>,
    #[serde(default)]
    pub older: Option<bool>,
    /// Istilah asli yang diucapkan ("pakde", "uwa").
    #[serde(default)]
    pub term: String,
    #[serde(default)]
    pub lineage: Option<String>,
    #[serde(default)]
    pub inferred: bool,
    pub confidence: f32,
    #[serde(default)]
    pub evidence: Vec<Evidence>,
    #[serde(default)]
    pub created_at: String,
    /// Edge kembar/tak bermakna (mis. orang menjadi kerabat dirinya sendiri setelah merge).
    /// Tombstone, bukan `DELETE`, agar ikut tersinkron dan tidak hidup lagi dari perangkat lain.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub retracted: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "snake_case")]
pub enum ReflectiveStatus {
    #[default]
    Active,
    PendingReview,
    Rejected,
}

/// Lapisan 3: prinsip / pola keputusan, wajib didukung beberapa episode.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Principle {
    pub id: String,
    pub subject: String,
    pub statement: String,
    #[serde(default)]
    pub domain: String,
    /// Asal pengaruh, mis. "didikan ibu".
    #[serde(default)]
    pub origin: Option<String>,
    pub confidence: f32,
    pub evidence: Vec<Evidence>,
    #[serde(default)]
    pub valid_from: Option<String>,
    #[serde(default)]
    pub valid_to: Option<String>,
    #[serde(default)]
    pub status: ReflectiveStatus,
    #[serde(default)]
    pub derived_at: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "snake_case")]
pub enum DispositionKind {
    /// Sifat: sabar, pemarah, pemalu.
    #[default]
    Trait,
    /// Nilai hidup: kejujuran, keluarga dulu.
    Value,
}

/// Lapisan 3: sifat/nilai jangka panjang dengan masa berlaku. Berbeda dengan
/// `Emotion` (sesaat, per episode) yang tidak pernah otomatis menjadi disposisi.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Disposition {
    pub id: String,
    pub subject: String,
    pub kind: DispositionKind,
    pub label: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub valid_from: Option<String>,
    #[serde(default)]
    pub valid_to: Option<String>,
    pub confidence: f32,
    pub evidence: Vec<Evidence>,
    #[serde(default)]
    pub superseded_by: Option<String>,
    #[serde(default)]
    pub status: ReflectiveStatus,
    #[serde(default)]
    pub derived_at: String,
}

/// Ringkasan satu fase hidup hasil konsolidasi.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct LifePhase {
    pub id: String,
    pub subject: String,
    pub name: String,
    #[serde(default)]
    pub start: Option<String>,
    #[serde(default)]
    pub end: Option<String>,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub episode_ids: Vec<String>,
    #[serde(default)]
    pub updated_at: String,
}

/// Lapisan 4: gaya bertutur subjek.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct VoiceProfile {
    pub subject: String,
    #[serde(default)]
    pub style: String,
    #[serde(default)]
    pub idioms: Vec<(String, u32)>,
    #[serde(default)]
    pub language_mix: BTreeMap<String, f32>,
    #[serde(default)]
    pub sample_quotes: Vec<String>,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "snake_case")]
pub enum JobStatus {
    #[default]
    Queued,
    Running,
    Done,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Job {
    pub id: String,
    pub kind: String,
    #[serde(default)]
    pub payload: serde_json::Value,
    #[serde(default)]
    pub status: JobStatus,
    #[serde(default)]
    pub attempts: u32,
    #[serde(default = "default_max_attempts")]
    pub max_attempts: u32,
    pub idempotency_key: String,
    #[serde(default)]
    pub progress_done: u32,
    #[serde(default)]
    pub progress_total: u32,
    #[serde(default)]
    pub stage: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub batch_id: Option<String>,
    #[serde(default)]
    pub run_after: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
}

fn default_max_attempts() -> u32 {
    3
}

/// Satu sesi import massal: progres untuk UI dan CLI.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ImportBatch {
    pub id: String,
    pub subject: String,
    pub label: String,
    #[serde(default)]
    pub total: u32,
    #[serde(default)]
    pub done: u32,
    #[serde(default)]
    pub failed: u32,
    #[serde(default)]
    pub duplicates: u32,
    #[serde(default)]
    pub failures: Vec<String>,
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReviewKind {
    /// Skor kepentingan di zona abu-abu.
    GrayZone,
    /// Dua fakta eksklusif sama-sama berlaku di periode yang sama.
    Conflict,
    /// Kemungkinan dua entitas merujuk hal yang sama.
    EntityMerge,
    /// Fakta/episode confidence rendah.
    Quarantine,
    /// Prinsip/disposisi yang lolos verifikasi tapi butuh konfirmasi.
    Reflective,
    /// Kandidat pelajaran proyek yang menunggu keputusan manusia.
    LessonCandidate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "snake_case")]
pub enum ReviewStatus {
    #[default]
    Open,
    Approved,
    Rejected,
}

/// Antrean review manusia. Keputusan dipakai sebagai contoh few-shot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ReviewItem {
    pub id: String,
    pub subject: String,
    pub kind: ReviewKind,
    pub summary: String,
    /// ID record yang terlibat (fakta, entitas, stream_item, ...).
    #[serde(default)]
    pub targets: Vec<String>,
    #[serde(default)]
    pub payload: serde_json::Value,
    #[serde(default)]
    pub status: ReviewStatus,
    #[serde(default)]
    pub note: Option<String>,
    pub created_at: String,
    #[serde(default)]
    pub resolved_at: Option<String>,
}

/// Sesi kerja satu agent AI (Claude Code, Antigravity, ...) pada satu proyek.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Session {
    /// ID sesi dari client (dibersihkan agar valid sebagai kunci record).
    pub id: String,
    pub subject: String,
    #[serde(default)]
    pub client: String,
    #[serde(default)]
    pub project: Option<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub worktree: Option<String>,
    /// Prompt pengguna pertama (setelah penyaring privasi), untuk judul di UI.
    #[serde(default)]
    pub first_prompt: String,
    #[serde(default)]
    pub prompt_counter: u32,
    /// Jumlah pemanggilan tool yang tercatat.
    #[serde(default)]
    pub tool_uses: u32,
    /// Jumlah episode (observasi + ringkasan) yang lahir dari sesi ini.
    #[serde(default)]
    pub episodes: u32,
    /// `active` | `completed`
    #[serde(default = "default_session_status")]
    pub status: String,
    #[serde(default)]
    pub started_at: String,
    #[serde(default)]
    pub last_activity_at: String,
    #[serde(default)]
    pub completed_at: Option<String>,
    /// Pemakaian token yang dilaporkan client, dijumlah sepanjang sesi.
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    /// Jumlah perintah shell dan jumlah pemanggilan tool yang gagal.
    #[serde(default)]
    pub commands: u32,
    #[serde(default)]
    pub failures: u32,
    /// Sesi asal bila sesi ini lanjutan (penanda handoff teramati di prompt pertama).
    #[serde(default)]
    pub handoff_from: Option<crate::trace::HandoffRef>,
    /// Jalur penangkapan: `hook` (bawaan, kosong = hook) atau `poll` (dibaca dari session
    /// store milik client).
    #[serde(default)]
    pub capture: String,
}

fn default_session_status() -> String {
    "active".into()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "snake_case")]
pub enum LessonKind {
    /// Koreksi dari pengguna terhadap cara kerja/keluaran agent.
    Correction,
    /// Konvensi/aturan proyek (penamaan, struktur, alur kerja).
    #[default]
    Convention,
    /// Jebakan: hal yang mahal ditemukan ulang (gotcha).
    Pitfall,
    /// Temuan tentang cara kerja sistem.
    Discovery,
    /// Alur kerja: urutan langkah yang benar untuk suatu tugas di proyek ini.
    Workflow,
    /// Pola debug: gejala, penyebab, dan jalan perbaikan yang terbukti.
    DebuggingPattern,
}

impl LessonKind {
    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "correction" | "koreksi" => LessonKind::Correction,
            "pitfall" | "gotcha" | "jebakan" => LessonKind::Pitfall,
            "discovery" | "temuan" => LessonKind::Discovery,
            "workflow" | "alur" | "alur_kerja" => LessonKind::Workflow,
            "debugging_pattern" | "debugging-pattern" | "debug" | "pola_debug" => LessonKind::DebuggingPattern,
            _ => LessonKind::Convention,
        }
    }
    pub fn label_id(self) -> &'static str {
        match self {
            LessonKind::Correction => "koreksi",
            LessonKind::Convention => "konvensi",
            LessonKind::Pitfall => "jebakan",
            LessonKind::Discovery => "temuan",
            LessonKind::Workflow => "alur",
            LessonKind::DebuggingPattern => "pola debug",
        }
    }
    /// Nama stabil (sama dengan bentuk serde), untuk filter dan frontmatter skill.
    pub fn as_str(self) -> &'static str {
        match self {
            LessonKind::Correction => "correction",
            LessonKind::Convention => "convention",
            LessonKind::Pitfall => "pitfall",
            LessonKind::Discovery => "discovery",
            LessonKind::Workflow => "workflow",
            LessonKind::DebuggingPattern => "debugging_pattern",
        }
    }
    /// Urai nama jenis secara ketat (untuk filter: nama asing = galat, bukan daftar kosong).
    pub fn parse_strict(s: &str) -> Option<Self> {
        let k = Self::parse(s);
        (k != LessonKind::Convention || matches!(s.trim().to_ascii_lowercase().as_str(), "convention" | "konvensi")).then_some(k)
    }
}

/// Status pelajaran yang dikenal.
pub const LESSON_STATUSES: &[&str] = &["candidate", "active", "archived", "promoted", "rejected", "superseded"];

/// Hasil penilaian evaluator atas kandidat pelajaran (tiga peluang 0..1).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct LessonEval {
    /// Tugas di sesi sumber selesai dengan berhasil (prasyarat, bukan satu suara).
    pub task_success: f32,
    /// Pelajaran dapat dipakai ulang (koreksi, alur, atau pola debug).
    pub reusable: f32,
    /// Pelajaran didukung bukti konkret di event sesi.
    pub grounded: f32,
    /// Rata-rata ketiganya.
    pub score: f32,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub at: String,
}

/// Pelajaran proyek: konvensi, koreksi, atau jebakan yang berulang. Judul yang
/// sama (ternormalisasi) dalam satu proyek menambah `occurrences`, bukan duplikat.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Lesson {
    pub id: String,
    pub subject: String,
    #[serde(default)]
    pub project: Option<String>,
    #[serde(default)]
    pub kind: LessonKind,
    pub title: String,
    /// Kunci dedup: judul ternormalisasi.
    #[serde(default)]
    pub title_key: String,
    #[serde(default)]
    pub detail: String,
    #[serde(default = "default_occurrences")]
    pub occurrences: u32,
    #[serde(default)]
    pub evidence: Vec<Evidence>,
    /// `candidate` (menunggu review) | `active` | `archived` | `promoted` (sudah menjadi
    /// prinsip) | `rejected` | `superseded`. Hanya `active` yang sampai ke agent dan hub.
    #[serde(default = "default_session_status")]
    pub status: String,
    #[serde(default)]
    pub promoted_to: Option<String>,
    /// Alasan kurasi saat diarsipkan. Berawalan `salah:` = pelajaran keliru; ekstraksi dan
    /// impor repo tim tidak boleh menghidupkannya kembali.
    #[serde(default)]
    pub archived_reason: Option<String>,
    /// Waktu terakhir dikurasi manual (arsip/pulihkan/sunting).
    #[serde(default)]
    pub curated_at: Option<String>,
    /// Kapan pelajaran berlaku: pemicu berupa perintah, path, atau pesan galat.
    #[serde(default)]
    pub applicability: String,
    #[serde(default)]
    pub tags: Vec<String>,
    /// `extracted` (dari pipeline; kosong = extracted) | `authored` (ditulis orang/agent
    /// dari sebuah sesi) | `imported` (dari repo tim).
    #[serde(default)]
    pub origin: String,
    /// Sesi agent yang melahirkan pelajaran ini.
    #[serde(default)]
    pub source_session: Option<String>,
    /// ID event sesi (`ev:...`) yang menjadi bukti.
    #[serde(default)]
    pub evidence_events: Vec<String>,
    #[serde(default)]
    pub eval: Option<LessonEval>,
    /// Catatan saat disetujui/ditolak.
    #[serde(default)]
    pub review_note: Option<String>,
    #[serde(default)]
    pub reviewed_at: Option<String>,
    /// ID pelajaran pengganti (status `superseded`).
    #[serde(default)]
    pub superseded_by: Option<String>,
    /// Path `SKILL.md` bila pelajaran sudah dipromosikan menjadi skill proyek.
    #[serde(default)]
    pub skill_path: Option<String>,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
}

impl Default for Lesson {
    fn default() -> Self {
        Lesson {
            id: String::new(),
            subject: String::new(),
            project: None,
            kind: LessonKind::default(),
            title: String::new(),
            title_key: String::new(),
            detail: String::new(),
            occurrences: 1,
            evidence: Vec::new(),
            status: "active".into(),
            promoted_to: None,
            archived_reason: None,
            curated_at: None,
            applicability: String::new(),
            tags: Vec::new(),
            origin: String::new(),
            source_session: None,
            evidence_events: Vec::new(),
            eval: None,
            review_note: None,
            reviewed_at: None,
            superseded_by: None,
            skill_path: None,
            created_at: String::new(),
            updated_at: String::new(),
        }
    }
}

/// Metadata proyek yang diisi pengguna: repositori git, catatan bergaya Obsidian
/// (tautan `[[Proyek Lain]]`), dan tag untuk mengelompokkan proyek.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, JsonSchema)]
pub struct ProjectMeta {
    /// Deterministik dari (subjek, kunci proyek): lihat [`crate::project::project_meta_id`].
    pub id: String,
    pub subject: String,
    /// Nama proyek sebagaimana ditampilkan.
    pub project: String,
    /// [`crate::project::project_key`] dari `project`.
    #[serde(default)]
    pub project_key: String,
    /// URL remote atau nama repositori git (mis. `github.com/org/repo`).
    #[serde(default)]
    pub repo: Option<String>,
    /// Catatan bebas; `[[Nama]]`, `[[Nama|label]]`, dan `[[Nama#bagian]]` menjadi tautan proyek.
    #[serde(default)]
    pub notes: String,
    /// Target tautan `[[...]]` hasil parse `notes` (untuk backlink).
    #[serde(default)]
    pub links: Vec<String>,
    /// Tag grup proyek (tanpa `#`), mis. `OPERON`, `backend/api`.
    #[serde(default)]
    pub tags: Vec<String>,
    /// [`crate::project::root_key_of`] akar repo lokal yang pernah terlihat untuk nama ini.
    /// Dipakai agar dua repo berbeda yang kebetulan bernama sama tidak digabung.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub root_keys: Vec<String>,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
}

impl ProjectMeta {
    /// Bentuk metadata baru/terbarui dengan normalisasi tag dan parse tautan dari catatan.
    pub fn build(subject: &str, project: &str, repo: Option<&str>, notes: &str, tags: &[String], prev: Option<&ProjectMeta>) -> Self {
        let now = crate::ids::now_rfc3339();
        let project = project.trim().to_string();
        let key = crate::project::project_key(&project);
        let links = crate::project::parse_wikilinks(notes).into_iter().filter(|l| !crate::project::same_project(l, &project)).collect();
        Self {
            id: crate::project::project_meta_id(subject, &project),
            subject: subject.to_string(),
            project,
            project_key: key,
            repo: repo.map(str::trim).filter(|r| !r.is_empty()).map(str::to_string),
            notes: notes.trim_end().to_string(),
            links,
            tags: crate::project::normalize_tags(tags),
            root_keys: prev.map(|p| p.root_keys.clone()).unwrap_or_default(),
            created_at: prev.map(|p| p.created_at.clone()).filter(|c| !c.is_empty()).unwrap_or_else(|| now.clone()),
            updated_at: now,
        }
    }
}

fn default_occurrences() -> u32 {
    1
}

impl Lesson {
    /// Diarsipkan karena keliru (bukan sekadar usang): jangan dihidupkan kembali otomatis.
    pub fn is_rejected(&self) -> bool {
        self.status == "rejected"
            || (self.status == "archived"
                && self.archived_reason.as_deref().is_some_and(|r| r.trim_start().to_lowercase().starts_with("salah:")))
    }

    /// Nama folder skill: `[a-z0-9-]`, paling panjang 64 karakter, dari judul ternormalisasi.
    pub fn skill_slug(&self) -> String {
        let mut out = String::new();
        for c in self.title_key.chars() {
            if c.is_ascii_alphanumeric() {
                out.push(c.to_ascii_lowercase());
            } else if !out.ends_with('-') && !out.is_empty() {
                out.push('-');
            }
            if out.len() >= 64 {
                break;
            }
        }
        let out = out.trim_matches('-').to_string();
        if out.is_empty() {
            format!("pelajaran-{}", self.id.chars().filter(|c| c.is_ascii_alphanumeric()).take(12).collect::<String>().to_lowercase())
        } else {
            out
        }
    }

    /// Kunci dedup judul: huruf kecil, tanpa tanda baca, spasi tunggal.
    pub fn title_key_of(title: &str) -> String {
        let mut out = String::new();
        let mut last_space = true;
        for c in title.trim().to_lowercase().chars() {
            if c.is_alphanumeric() {
                out.push(c);
                last_space = false;
            } else if !last_space {
                out.push(' ');
                last_space = true;
            }
        }
        out.trim().to_string()
    }
}

impl Job {
    /// Job baru yang siap dijalankan sekarang.
    pub fn new(kind: &str, payload: serde_json::Value, idempotency_key: String, batch_id: Option<String>) -> Self {
        let now = crate::ids::now_rfc3339();
        Self {
            id: crate::new_id(),
            kind: kind.to_string(),
            payload,
            status: JobStatus::Queued,
            attempts: 0,
            max_attempts: 3,
            idempotency_key,
            progress_done: 0,
            progress_total: 0,
            stage: None,
            error: None,
            batch_id,
            run_after: now.clone(),
            created_at: now.clone(),
            updated_at: now,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statement_drops_word_repeated_at_seam() {
        assert_eq!(
            join_without_seam_repeat("Engram mengubah perilaku recall", "recall dengan project"),
            "Engram mengubah perilaku recall dengan project"
        );
        assert_eq!(join_without_seam_repeat("Engram mengutamakan entitas", "Entitas Project"), "Engram mengutamakan entitas Project");
        assert_eq!(join_without_seam_repeat("Engram memakai", "SurrealDB"), "Engram memakai SurrealDB");
        assert_eq!(join_without_seam_repeat("Engram", ""), "Engram");
    }

    fn fact(from: Option<&str>, to: Option<&str>) -> Fact {
        Fact {
            id: "f".into(),
            subject: "s".into(),
            entity_id: "e".into(),
            predicate: "mendukung".into(),
            category: "afiliasi_politik".into(),
            object_entity: None,
            object_text: "Partai A".into(),
            kind: FactKind::Preference,
            exclusive: true,
            time: TimeRef::Unknown,
            valid_from: from.map(Into::into),
            valid_to: to.map(Into::into),
            ongoing: false,
            time_confidence: 1.0,
            observed_at: "2024-01-01".into(),
            confidence: 0.9,
            evidence: vec![],
            status: FactStatus::Active,
            superseded_by: None,
            supersedes: None,
            created_at: String::new(),
            verified_at: None,
        }
    }

    #[test]
    fn fact_validity_window() {
        let f = fact(Some("1999-01-01"), Some("2015-12-31"));
        assert!(f.valid_at("2005-06-01"));
        assert!(!f.valid_at("2020-01-01"));
        assert!(!f.is_current());
        assert!(fact(Some("2019-01-01"), None).is_current());
    }

    #[test]
    fn old_records_without_new_fields_still_deserialize() {
        let json = serde_json::json!({
            "id": "e1", "subject": "s", "kind": "person", "name": "Karno"
        });
        let e: Entity = serde_json::from_value(json).unwrap();
        assert_eq!(e.status, EntityStatus::Provisional);
    }

    #[test]
    fn source_kind_roundtrip() {
        assert_eq!(SourceKind::parse("Interview"), Some(SourceKind::Interview));
        assert_eq!(SourceKind::parse("agent_conversation"), Some(SourceKind::AgentConversation));
        assert!(SourceKind::Interview.is_biographic());
        assert!(!SourceKind::Lifelog.is_biographic());
    }

    #[test]
    fn entity_kind_infers_technical_names() {
        assert_eq!(EntityKind::parse_with_name("person", "BACKEND/api-master-sensor"), EntityKind::Project);
        assert_eq!(
            EntityKind::parse_with_name("", "total_value_formulation_test.go pada BACKEND/api-data-warehouse"),
            EntityKind::Component
        );
        assert_eq!(EntityKind::parse_with_name("person", "berkas autentikasi pada BACKEND/api-trans-stock-company"), EntityKind::Component);
        assert_eq!(EntityKind::parse_with_name("project", "LLM-MEMORY"), EntityKind::Project);
        assert_eq!(EntityKind::parse_with_name("tool", "SurrealDB"), EntityKind::Tool);
        assert_eq!(EntityKind::parse_with_name("person", "Pakde Karno"), EntityKind::Person);
    }

    #[test]
    fn lesson_title_key_normalizes() {
        assert_eq!(Lesson::title_key_of("  Jangan commit tanpa izin!! (VOLTUNES) "), "jangan commit tanpa izin voltunes");
        assert_eq!(obs_type_label(Some("bugfix")), "bugfix");
        assert_eq!(obs_type_label(None), "cerita");
    }

    #[test]
    fn parse_source_tag_extracts_client_and_project() {
        assert_eq!(parse_source_tag("antigravity:LLM-MEMORY"), (Some("antigravity".into()), Some("LLM-MEMORY".into())));
        assert_eq!(parse_source_tag("claude-code"), (Some("claude-code".into()), None));
    }

    #[test]
    fn fact_category_normalization_rules() {
        use super::{EntityKind, FactCategory as C, UNKNOWN_CATEGORY_CONFIDENCE, normalize_fact_category as norm};
        // Pelaku proyek dengan kategori biografi: "dikelola oleh" -> workflow.
        let c = norm("afiliasi_politik", "dikelola oleh", EntityKind::Project);
        assert_eq!((c.category, c.changed), (C::Workflow, true));
        assert_eq!(norm("afiliasi_politik", "mendukung", EntityKind::Project).category, C::Lainnya);
        // Orang + tech_stack -> preferensi_tool.
        assert_eq!(norm("tech_stack", "menggunakan", EntityKind::Person).category, C::PreferensiTool);
        // Orang tetap boleh berafiliasi politik.
        assert_eq!(
            norm("afiliasi_politik", "mendukung", EntityKind::Person),
            super::CategoryCheck { category: C::AfiliasiPolitik, confidence_factor: 1.0, changed: false }
        );
        // Kategori asing -> lainnya, keyakinan turun.
        let u = norm("latensi_konteks", "memiliki", EntityKind::Project);
        assert_eq!((u.category, u.confidence_factor), (C::Lainnya, UNKNOWN_CATEGORY_CONFIDENCE));
        // Sinonim & ejaan.
        assert_eq!(norm("Tech Stack", "menggunakan", EntityKind::Project).category, C::TechStack);
        assert_eq!(norm("teknologi", "menggunakan", EntityKind::Project).category, C::TechStack);
        assert_eq!(norm("fitur", "memiliki", EntityKind::Project).category, C::Komponen);
        // Keadaan sesaat.
        assert_eq!(norm("infrastruktur", "dideploy ke versi", EntityKind::Project).category, C::Peristiwa);
        assert_eq!(norm("arsitektur", "mengalami", EntityKind::Project).category, C::BugFix);
        // Semua nilai baku bolak-balik.
        for c in C::ALL {
            assert_eq!(C::parse(c.as_str()), Some(c));
        }
    }
}
