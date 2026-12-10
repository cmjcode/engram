//! Konfigurasi platform (dibaca dari `memory.toml`). Semua field punya default
//! yang mengarah ke infrastruktur inferensi lokal (vLLM + TEI).

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct MemoryConfig {
    pub vault: VaultConfig,
    pub llm: LlmConfig,
    pub embedding: EmbeddingConfig,
    pub index: IndexConfig,
    pub pipeline: PipelineConfig,
    pub score: ScoreConfig,
    pub distill: DistillConfig,
    pub retrieval: RetrievalConfig,
    pub schedule: ScheduleConfig,
    pub server: ServerConfig,
    pub transcription: TranscriptionConfig,
    pub backup: BackupConfig,
    pub privacy: PrivacyConfig,
    pub inject: InjectConfig,
    pub lessons: LessonsConfig,
    pub repo_share: RepoShareConfig,
    pub hub: HubConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct VaultConfig {
    pub path: PathBuf,
    /// Subjek default bila perintah tidak menyebut `--subject`.
    pub default_subject: String,
    /// Backend KV: "surrealkv" (default) atau "mem" (uji). "rocksdb" (v0.3) = alias surrealkv.
    pub engine: String,
}

impl Default for VaultConfig {
    fn default() -> Self {
        Self { path: PathBuf::from("vault"), default_subject: "default".into(), engine: "surrealkv".into() }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct LlmConfig {
    /// Endpoint OpenAI-compatible (vLLM), tanpa `/chat/completions`.
    pub base_url: String,
    /// Nama env var berisi API key (opsional untuk vLLM lokal).
    pub api_key_env: Option<String>,
    /// API key langsung (dipakai bila env var kosong). Untuk aplikasi desktop yang tidak
    /// mewarisi env shell; disimpan apa adanya di memory.toml.
    pub api_key: Option<String>,
    /// Model besar: ekstraksi, distilasi, verifikasi. `"auto"` (atau kosong) =
    /// pakai model pertama di `GET /models` server, dipilih ulang bila server ganti model.
    pub extract_model: String,
    /// Model ringan: segmentasi, klasifikasi, adjudikasi. Mendukung `"auto"`.
    pub light_model: String,
    /// Base URL khusus model ringan bila beda server.
    pub light_base_url: Option<String>,
    pub temperature: f32,
    pub max_tokens: u32,
    pub timeout_secs: u64,
    pub max_retries: u32,
    /// "json_schema" (guided decoding vLLM), "json_object", atau "none".
    pub json_mode: String,
    /// Kirim `chat_template_kwargs.enable_thinking=false` (Qwen3).
    pub disable_thinking: bool,
}

impl Default for LlmConfig {
    fn default() -> Self {
        Self {
            base_url: "http://localhost:5211/v1".into(),
            api_key_env: None,
            api_key: None,
            extract_model: "/models/Qwen3.6-35B-A3B-FP8".into(),
            light_model: "/models/gemma-4-12B-it".into(),
            light_base_url: None,
            temperature: 0.1,
            max_tokens: 4096,
            timeout_secs: 180,
            max_retries: 2,
            json_mode: "json_schema".into(),
            disable_thinking: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct EmbeddingConfig {
    /// Endpoint OpenAI-compatible `/v1/embeddings` (TEI mendukungnya).
    pub base_url: String,
    pub model: String,
    pub dimension: usize,
    pub batch_size: usize,
    pub api_key_env: Option<String>,
    /// API key langsung (dipakai bila env var kosong).
    pub api_key: Option<String>,
    /// "openai" (default) atau "hash" (deterministik, tanpa server; untuk uji/offline).
    pub provider: String,
}

impl Default for EmbeddingConfig {
    fn default() -> Self {
        Self {
            base_url: "http://localhost:8081/v1".into(),
            model: "BAAI/bge-m3".into(),
            dimension: 1024,
            batch_size: 32,
            api_key_env: None,
            api_key: None,
            provider: "openai".into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct IndexConfig {
    /// "hnsw" (memori, cepat) atau "diskann" (disk, untuk data sangat besar).
    pub vector: String,
    pub hnsw_m: u32,
    pub hnsw_efc: u32,
    /// Parameter ef saat query.
    pub ef_search: u32,
}

impl Default for IndexConfig {
    fn default() -> Self {
        Self { vector: "hnsw".into(), hnsw_m: 16, hnsw_efc: 150, ef_search: 80 }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PipelineConfig {
    /// Jendela teks maksimum per panggilan segmentasi.
    pub max_window_chars: usize,
    /// Kemiripan >= ini dengan episode lama -> dianggap penceritaan ulang.
    pub merge_similarity: f32,
    /// Kemiripan >= ini untuk kandidat rangkuman episode saat compact.
    pub compact_similarity: f32,
    /// Minimal jumlah episode dalam satu cluster untuk dirangkum saat compact.
    pub compact_min_episodes: usize,
    /// Kemiripan nama entitas >= ini -> gabung otomatis (entitas confirmed).
    pub entity_auto_merge: f32,
    /// Kemiripan di [review, auto_merge) -> adjudikasi LLM / review manusia.
    pub entity_review: f32,
    /// Fakta dengan confidence < ini dikarantina.
    pub min_fact_confidence: f32,
    /// Faktor confidence untuk detail baru dari penceritaan ulang.
    pub retelling_confidence_factor: f32,
    /// Jumlah contoh review terselesaikan yang dipakai sebagai few-shot.
    pub few_shot_examples: usize,
    /// Pekerja paralel pemroses job.
    pub workers: usize,
}

impl Default for PipelineConfig {
    fn default() -> Self {
        Self {
            max_window_chars: 6000,
            merge_similarity: 0.92,
            compact_similarity: 0.78,
            compact_min_episodes: 2,
            entity_auto_merge: 0.9,
            entity_review: 0.75,
            min_fact_confidence: 0.5,
            retelling_confidence_factor: 0.8,
            few_shot_examples: 6,
            workers: 2,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ScoreConfig {
    /// Ambang promosi untuk sumber volume tinggi (chat, lifelog).
    pub promote_threshold: f32,
    /// Di atas ini tapi di bawah promote -> zona abu-abu (review).
    pub gray_threshold: f32,
    /// Ambang untuk sumber biografis (wawancara, memoar).
    pub biographic_threshold: f32,
    pub max_noise_ratio: f32,
    pub min_chars: usize,
    pub stream_ttl_days: i64,
    pub half_life_days: f64,
}

impl Default for ScoreConfig {
    fn default() -> Self {
        Self {
            promote_threshold: 0.55,
            gray_threshold: 0.42,
            biographic_threshold: 0.2,
            max_noise_ratio: 0.6,
            min_chars: 40,
            stream_ttl_days: 90,
            half_life_days: 30.0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DistillConfig {
    /// Minimal episode bukti untuk prinsip/disposisi.
    pub min_evidence: usize,
    /// Bukti harus tersebar di minimal sekian tahun berbeda (atau fase hidup).
    pub min_distinct_periods: usize,
    pub cluster_similarity: f32,
    /// Prinsip dengan confidence di bawah ini masuk review, bukan aktif.
    pub auto_accept_confidence: f32,
}

impl Default for DistillConfig {
    fn default() -> Self {
        Self { min_evidence: 3, min_distinct_periods: 2, cluster_similarity: 0.72, auto_accept_confidence: 0.75 }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RetrievalConfig {
    pub rrf_k: f32,
    pub top_k: usize,
    pub candidate_k: usize,
    /// Anggaran konteks (perkiraan token = karakter/4).
    pub context_budget_tokens: usize,
    /// Kemiripan vektor minimum agar hasil dianggap relevan.
    pub min_similarity: f32,
    pub graph_hops: usize,
    /// Anggaran default (perkiraan token) untuk teks setiap tool MCP selain `recall`
    /// (`project_context`, `who_is`, `timeline`, `get_episodes`, ...). Klien bisa
    /// menaikkannya per panggilan lewat argumen `budget`.
    pub tool_budget_tokens: usize,
    /// Anggaran tambahan (perkiraan token) untuk bagian "Ekosistem grup" di
    /// `project_context` bila proyek tergabung dalam grup (tag bersama, mis. `VOLTUNES`).
    /// Dipakai saat klien tidak memberi `budget`; bila `budget` diberi, grup mendapat ~40%.
    pub group_budget_tokens: usize,
    /// Relevansi (kosinus embedding) minimal agar prinsip kerja ikut tampil di
    /// `project_context` dan konteks awal sesi. Di bawah ini prinsip dianggap tidak terkait
    /// (mis. prinsip UI di proyek backend) dan tidak dirender.
    pub principle_min_relevance: f32,
    /// Kosinus minimal agar episode yang tidak berbagi kata topik dengan query tetap dianggap
    /// relevan di `recall`. `min_similarity` (0,35) terlalu rendah untuk bge-m3: teks yang
    /// sama sekali tak terkait ("resep rendang" vs laporan umur ayam) sudah 0,32-0,43,
    /// sedangkan yang relevan 0,50-0,62. Di bawah ini episode butuh kecocokan kata topik,
    /// entitas yang disebut di query, atau (berlingkup proyek) episode proyek itu sendiri.
    pub relevance_min_similarity: f32,
}

impl Default for RetrievalConfig {
    fn default() -> Self {
        Self {
            rrf_k: 60.0,
            top_k: 8,
            candidate_k: 40,
            context_budget_tokens: 3000,
            min_similarity: 0.35,
            graph_hops: 2,
            tool_budget_tokens: 2500,
            group_budget_tokens: 3000,
            principle_min_relevance: 0.45,
            relevance_min_similarity: 0.45,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ScheduleConfig {
    pub consolidate_hours: u64,
    pub distill_hours: u64,
    pub voice_hours: u64,
    pub compact_hours: u64,
    pub export_hours: u64,
    pub inbox_poll_secs: u64,
    /// Interval cek perubahan folder penting (detik, 0 = hanya manual).
    pub watch_poll_secs: u64,
    /// Interval proses ulang otomatis sumber yang gagal (menit, 0 = mati).
    pub retry_failed_minutes: u64,
    /// Batas proses ulang otomatis per sumber; setelahnya hanya manual.
    pub retry_failed_max: u32,
    /// Interval pemadatan fisik database (`ALTER SYSTEM COMPACT`, jam; 0 = mati).
    /// Membuang versi lama yang tertimpa agar `db-skv/` tidak tumbuh tanpa batas.
    pub storage_compact_hours: u64,
    /// Jumlah folder ekspor otomatis terbaru yang disimpan di `exports/` (0 = simpan semua).
    pub export_keep: usize,
    /// Interval impor sesi dari session store client tanpa hook engram (detik, 0 = mati).
    /// Tiap giliran yang diimpor memicu ekstraksi LLM; jalankan
    /// `engram sessions sync --dry-run` dulu untuk melihat jumlahnya.
    pub session_sync_secs: u64,
    /// Batas giliran yang diimpor per putaran otomatis.
    pub session_sync_max_turns: usize,
}

impl Default for ScheduleConfig {
    fn default() -> Self {
        Self {
            consolidate_hours: 24,
            distill_hours: 24,
            voice_hours: 168,
            compact_hours: 168,
            export_hours: 24,
            inbox_poll_secs: 10,
            watch_poll_secs: 30,
            retry_failed_minutes: 10,
            retry_failed_max: 20,
            storage_compact_hours: 24,
            export_keep: 7,
            session_sync_secs: 0,
            session_sync_max_turns: 20,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ServerConfig {
    pub bind: String,
    /// Token bearer opsional untuk API & MCP HTTP (env var). Token ini global:
    /// boleh menyentuh semua subjek dan semua endpoint.
    pub token_env: Option<String>,
    /// Nama env var berisi token per subjek untuk isolasi tenant, format
    /// `subjekA=tokenA,subjekB=tokenB`. Request dengan token subjek hanya boleh
    /// menyentuh subjek itu (`/api/subjects/{s}/...`, `/mcp` dengan `subject` dipaksa,
    /// review/sumber miliknya); endpoint lain (settings, storage, update, services)
    /// ditolak 403. Boleh dipakai tanpa `token_env` (hanya token subjek yang berlaku).
    pub subject_tokens_env: Option<String>,
    pub max_upload_mb: usize,
    /// Email akun hub (login GitHub/Google) yang boleh menyinkronkan vault dengan server ini
    /// lewat `/api/vault-sync/*` (aplikasi desktop: isi URL server lalu klik Sync). Kosong =
    /// hanya token global (`token_env`). Ditambah env `ENGRAM_SYNC_OWNERS` (pisah koma).
    pub sync_owners: Vec<String>,
}

impl ServerConfig {
    /// Email pemilik sync (config + env `ENGRAM_SYNC_OWNERS`), huruf kecil.
    pub fn sync_owner_emails(&self) -> Vec<String> {
        let env = std::env::var("ENGRAM_SYNC_OWNERS").unwrap_or_default();
        self.sync_owners.iter().map(String::as_str).chain(env.split(',')).map(|e| e.trim().to_ascii_lowercase()).filter(|e| e.contains('@')).collect()
    }
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            bind: "127.0.0.1:7878".into(),
            token_env: Some("MEMORY_TOKEN".into()),
            subject_tokens_env: Some("MEMORY_SUBJECT_TOKENS".into()),
            max_upload_mb: 512,
            sync_owners: vec![],
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct TranscriptionConfig {
    /// Endpoint OpenAI-compatible `/v1/audio/transcriptions` (Whisper).
    pub base_url: Option<String>,
    pub model: String,
    pub language: Option<String>,
}

impl Default for TranscriptionConfig {
    fn default() -> Self {
        Self { base_url: None, model: "whisper-large-v3".into(), language: Some("id".into()) }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct BackupConfig {
    /// Penerima `age` (age1...) untuk enkripsi backup. Kosong = tanpa enkripsi.
    pub age_recipient: Option<String>,
}

/// Penyaring privasi sebelum teks disimpan (lihat [`crate::privacy`]).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PrivacyConfig {
    /// Ganti rahasia (API key, token, kunci privat, kredensial URL) dengan penanda.
    pub redact: bool,
    /// Aktifkan juga pola generik (`*_PASSWORD=`, `*_TOKEN=`, `Authorization: Bearer`).
    pub redact_generic: bool,
    /// Nama pola bawaan yang dimatikan (lihat `privacy::pattern_names`).
    pub disabled_patterns: Vec<String>,
}

impl Default for PrivacyConfig {
    fn default() -> Self {
        Self { redact: true, redact_generic: false, disabled_patterns: vec![] }
    }
}

/// Injeksi konteks saat sesi agent dimulai (hook `SessionStart`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct InjectConfig {
    pub enabled: bool,
    /// Batas karakter keluaran; Claude Code memotong stdout hook > 10.000 karakter.
    pub max_chars: usize,
    /// Jumlah observasi/episode terbaru di indeks.
    pub observations: usize,
    /// Jumlah ringkasan sesi terakhir yang ditampilkan.
    pub sessions: usize,
    /// Sertakan memori dari semua client AI, bukan hanya client yang sedang dipakai.
    pub include_all_clients: bool,
    /// Bagian (%) kuota `observations` untuk keputusan & aturan (episode `decision`/`lesson`
    /// atau yang memuat keputusan) dalam `decisions_window_days` terakhir, di luar yang
    /// terbaru. Tanpa ini indeks hanya berisi observasi hari ini.
    pub decisions_pct: usize,
    /// Bagian (%) kuota `observations` untuk episode yang paling sering diceritakan ulang.
    pub frequent_pct: usize,
    /// Jendela waktu (hari) keranjang keputusan & aturan.
    pub decisions_window_days: u32,
}

impl Default for InjectConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            max_chars: 9500,
            observations: 30,
            sessions: 3,
            include_all_clients: true,
            decisions_pct: 30,
            frequent_pct: 20,
            decisions_window_days: 90,
        }
    }
}

/// Gerbang review pelajaran proyek (konvensi, jebakan, alur kerja) dari sesi agent.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct LessonsConfig {
    /// `auto`: pelajaran baru dari sesi menjadi kandidat lalu dinilai; skor tinggi disetujui
    /// otomatis, skor rendah ditolak, sisanya masuk antrean review. `always`: semua kandidat
    /// menunggu keputusan manusia. `off`: langsung aktif (perilaku sebelum gerbang ada).
    pub review_gate: String,
    /// Skor minimal untuk disetujui otomatis (mode `auto`).
    pub auto_accept_score: f32,
    /// Prasyarat persetujuan otomatis: tugas di sesi sumber dinilai berhasil.
    pub min_task_success: f32,
    /// Di bawah skor ini kandidat ditolak otomatis (mode `auto`).
    pub min_score: f32,
    /// Jumlah event sesi terbanyak yang dikirim ke evaluator.
    pub eval_max_events: usize,
    /// Batas karakter tiap teks event yang dikirim ke evaluator.
    pub eval_field_chars: usize,
}

impl Default for LessonsConfig {
    fn default() -> Self {
        Self { review_gate: "auto".into(), auto_accept_score: 0.75, min_task_success: 0.5, min_score: 0.6, eval_max_events: 80, eval_field_chars: 1200 }
    }
}

/// Memori proyek bersama (mode klien): repo yang punya `.engram/repo.toml` disinkronkan ke
/// hub tim; bundel `.engram/members/` lama masih dibaca (read-only) selama satu rilis.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RepoShareConfig {
    /// Saklar utama; `false` = tidak ada pull/push otomatis (perintah manual tetap jalan).
    pub enabled: bool,
    /// Tarik memori rekan tim saat sesi agent dimulai dan berkala (`auto_pull`).
    #[serde(alias = "auto_pull")]
    pub auto_import: bool,
    /// Kirim memori proyek perangkat ini saat sesi berakhir dan berkala (`auto_push`).
    #[serde(alias = "auto_push")]
    pub auto_export: bool,
    /// Interval cek berkala per repo yang dikenal (menit, 0 = hanya saat sesi agent).
    pub interval_minutes: u64,
    /// Hub bawaan untuk `engram login` dan `engram repo init` (mis. `https://engram.tim.id`).
    pub hub_url: Option<String>,
    /// Sertakan judul + ringkasan episode proyek (tanpa teks mentah) saat push.
    pub share_episodes: bool,
    /// Masih membaca bundel `.engram/members/` format lama milik rekan yang belum migrasi.
    pub legacy_import: bool,
}

impl Default for RepoShareConfig {
    fn default() -> Self {
        Self { enabled: true, auto_import: true, auto_export: true, interval_minutes: 15, hub_url: None, share_episodes: true, legacy_import: true }
    }
}

/// Mode server hub tim (`engram serve --hub`): akun Google/GitHub, repo bersama, change log.
/// Rahasia (JWT, client secret OAuth) hanya dibaca dari env var yang namanya ada di sini.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct HubConfig {
    pub enabled: bool,
    /// URL publik hub (mis. `https://engram.tim.id`); dipakai untuk redirect OAuth.
    pub base_url: String,
    /// Nama yang tampil di halaman login.
    pub name: String,
    /// Env var berisi rahasia JWT (>= 32 byte). Hub menolak start bila kosong.
    pub jwt_secret_env: String,
    pub google_client_id: String,
    pub google_client_secret_env: String,
    pub github_client_id: String,
    pub github_client_secret_env: String,
    /// Dasar URL callback bila berbeda dari `base_url` (di balik proxy).
    pub redirect_base: Option<String>,
    /// Origin yang boleh memanggil `/hub` lintas-origin; kosong = same-origin saja.
    pub allowed_origins: Vec<String>,
    pub access_minutes: i64,
    pub refresh_days: i64,
    /// Bawaan repo baru: join key saja tidak cukup, wajib verifikasi izin GitHub.
    pub require_github_verify: bool,
    /// Siapa pun yang login boleh membuat akun; `false` = hanya email yang sudah diundang.
    pub open_signup: bool,
    /// Hanya email dengan domain ini yang boleh login (kosong = semua).
    pub allowed_email_domains: Vec<String>,
    /// Percayai `X-Forwarded-For` hop pertama (di balik reverse proxy).
    pub trust_proxy: bool,
    pub max_records_per_push: usize,
    pub max_record_bytes: usize,
    pub max_records_per_member: usize,
    /// Record yang sudah dicabut dihapus dari hub setelah sekian hari.
    pub record_retention_days: u64,
}

impl Default for HubConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            base_url: String::new(),
            name: "Engram Hub".into(),
            jwt_secret_env: "ENGRAM_HUB_JWT_SECRET".into(),
            google_client_id: String::new(),
            google_client_secret_env: "ENGRAM_HUB_GOOGLE_SECRET".into(),
            github_client_id: String::new(),
            github_client_secret_env: "ENGRAM_HUB_GITHUB_SECRET".into(),
            redirect_base: None,
            allowed_origins: vec![],
            access_minutes: 60,
            refresh_days: 30,
            require_github_verify: false,
            open_signup: true,
            allowed_email_domains: vec![],
            trust_proxy: false,
            max_records_per_push: 2000,
            max_record_bytes: 64 * 1024,
            max_records_per_member: 20_000,
            record_retention_days: 90,
        }
    }
}

impl HubConfig {
    /// Timpa dengan env var (`ENGRAM_HUB_ENABLED`, `ENGRAM_HUB_BASE_URL`,
    /// `ENGRAM_HUB_GOOGLE_CLIENT_ID`, `ENGRAM_HUB_GITHUB_CLIENT_ID`) agar Docker cukup diatur lewat env.
    pub fn apply_env(&mut self) {
        let get = |k: &str| std::env::var(k).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        if let Some(v) = get("ENGRAM_HUB_ENABLED") {
            self.enabled = matches!(v.to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on");
        }
        if let Some(v) = get("ENGRAM_HUB_BASE_URL") {
            self.base_url = v;
        }
        if let Some(v) = get("ENGRAM_HUB_GOOGLE_CLIENT_ID") {
            self.google_client_id = v;
        }
        if let Some(v) = get("ENGRAM_HUB_GITHUB_CLIENT_ID") {
            self.github_client_id = v;
        }
        if let Some(v) = get("ENGRAM_HUB_TRUST_PROXY") {
            self.trust_proxy = matches!(v.to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on");
        }
    }

    /// Dasar URL untuk callback OAuth (tanpa garis miring akhir).
    pub fn redirect_base(&self) -> String {
        self.redirect_base.as_deref().filter(|r| !r.trim().is_empty()).unwrap_or(&self.base_url).trim_end_matches('/').to_string()
    }
}

/// API key dari env var `env` (bila terisi), selain itu dari nilai langsung.
pub fn resolve_api_key(env: Option<&str>, direct: Option<&str>) -> Option<String> {
    env.and_then(|k| std::env::var(k).ok())
        .filter(|k| !k.trim().is_empty())
        .or_else(|| direct.map(str::trim).filter(|k| !k.is_empty()).map(String::from))
}

/// Nilai model yang berarti "ikuti model yang sedang dilayani server".
pub const AUTO_MODEL: &str = "auto";

/// `true` bila nama model adalah `"auto"` (tanpa beda huruf besar/kecil) atau kosong.
pub fn is_auto_model(name: &str) -> bool {
    let n = name.trim();
    n.is_empty() || n.eq_ignore_ascii_case(AUTO_MODEL)
}

impl LlmConfig {
    pub fn resolved_api_key(&self) -> Option<String> {
        resolve_api_key(self.api_key_env.as_deref(), self.api_key.as_deref())
    }
}

impl EmbeddingConfig {
    pub fn resolved_api_key(&self) -> Option<String> {
        resolve_api_key(self.api_key_env.as_deref(), self.api_key.as_deref())
    }
}

impl MemoryConfig {
    pub fn from_toml(s: &str) -> Result<Self, toml::de::Error> {
        toml::from_str(s)
    }

    pub fn to_toml(&self) -> String {
        toml::to_string_pretty(self).unwrap_or_default()
    }

    /// Konfigurasi untuk uji: embedding hash, vault in-memory.
    pub fn for_tests(dimension: usize) -> Self {
        let mut c = Self::default();
        c.vault.engine = "mem".into();
        c.embedding.provider = "hash".into();
        c.embedding.dimension = dimension;
        // Tes pipeline umum tidak menyediakan jawaban evaluator; tes gerbang menyalakannya sendiri.
        c.lessons.review_gate = "off".into();
        c
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_roundtrips_through_toml() {
        let c = MemoryConfig::default();
        let back = MemoryConfig::from_toml(&c.to_toml()).unwrap();
        assert_eq!(back.embedding.dimension, 1024);
        assert_eq!(back.llm.base_url, "http://localhost:5211/v1");
    }

    #[test]
    fn partial_toml_uses_defaults() {
        let c = MemoryConfig::from_toml("[vault]\ndefault_subject = \"bapak\"\n").unwrap();
        assert_eq!(c.vault.default_subject, "bapak");
        assert_eq!(c.pipeline.merge_similarity, 0.92);
    }
}
