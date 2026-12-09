//! Runtime platform: merakit store + LLM + pipeline + retriever, menjalankan
//! antrean job (worker paralel, retry dengan backoff, progres batch) dan
//! scheduler pekerjaan berkala (konsolidasi, distilasi, profil suara, ekspor).

pub mod archive;
pub mod remap;
pub mod repo_bundle;
pub mod repo_hub;
#[cfg(test)]
mod repo_hub_tests;
pub mod storage;
pub mod sync;
pub mod sync_server;
pub mod watch;

use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::watch::Receiver;

use memory_core::model::{Job, JobStatus, ReviewStatus, Source, SourceStatus};
use memory_core::{MemoryConfig, ids::now_rfc3339};
use memory_extract::ingest::PROCESS_SOURCE;
use memory_extract::review::Decision;
use memory_extract::{Pipeline, Vault};
use memory_llm::{Embedder, LlmProvider, ModelRole};
use memory_retrieve::Retriever;
use memory_store::Store;

pub const PROMOTE_STREAM: &str = "promote_stream";
pub const CONSOLIDATE: &str = "consolidate";
pub const DISTILL: &str = "distill";
pub const VOICE: &str = "voice";
pub const COMPACT: &str = "compact";
pub const EXPORT: &str = "export";
pub const REVIEW: &str = "review";
pub const AUTO_REVIEW: &str = "auto_review";

/// Berkas di root vault yang mencatat pemadatan storage terakhir.
const STORAGE_COMPACT_FILE: &str = "storage_compact.json";
/// Pemadatan storage tidak dijalankan di menit-menit awal agar aplikasi cepat siap.
const STORAGE_COMPACT_WARMUP: Duration = Duration::from_secs(5 * 60);

#[derive(Debug, thiserror::Error)]
pub enum JobError {
    #[error(transparent)]
    Store(#[from] memory_store::StoreError),
    #[error(transparent)]
    Extract(#[from] memory_extract::ExtractError),
    #[error(transparent)]
    Retrieve(#[from] memory_retrieve::RetrieveError),
    #[error(transparent)]
    Llm(#[from] memory_llm::LlmError),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Invalid(String),
    /// Galat hub tim; `retry` = sementara (jaringan, 5xx, 429), diulang lewat backoff antrean.
    #[error("{msg}")]
    Hub { msg: String, retry: bool },
}

pub type Result<T> = std::result::Result<T, JobError>;

/// Pesan untuk vault v0.3 (RocksDB) yang belum dimigrasi ke SurrealKV.
pub fn legacy_vault_message(root: &std::path::Path) -> String {
    format!(
        "vault {} masih berformat engram v0.3 (RocksDB di db/), yang tidak bisa dibuka SurrealDB 4. \
         Migrasi: (1) dengan engram 0.3 jalankan `engram backup vault-v3.tar.gz`; \
         (2) dengan engram 0.4 jalankan `engram vault migrate-v3 vault-v3.tar.gz`. \
         Embedding dihitung ulang dan db/ lama diarsipkan sebagai db-rocksdb-v3.bak/.",
        root.display()
    )
}

/// Hasil proses ulang sumber yang gagal.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct RetryReport {
    /// Jumlah sumber berstatus gagal yang ditemukan.
    pub failed: u32,
    /// Diantre ulang sekarang.
    pub requeued: u32,
    /// Dilewati karena batas proses ulang otomatis sudah habis.
    pub exhausted: u32,
    /// Server LLM/embedding belum bisa dihubungi; tidak ada yang diantre.
    pub backend_error: Option<String>,
}

const AUTO_RETRIES: &str = "auto_retries";

#[derive(Clone)]
pub struct Runtime {
    pub cfg: Arc<MemoryConfig>,
    pub store: Store,
    pub pipeline: Pipeline,
    pub retriever: Retriever,
    pub vault: Vault,
    /// Satu sinkronisasi pada satu waktu (penjadwal & tombol UI).
    pub sync_lock: Arc<tokio::sync::Mutex<()>>,
    /// Satu pemindaian folder penting pada satu waktu (pemantau latar & tombol UI).
    pub watch_lock: Arc<tokio::sync::Mutex<()>>,
    /// Satu eksekusi review otomatis pada satu waktu (pemantau latar & tombol UI).
    pub review_lock: Arc<tokio::sync::Mutex<()>>,
}

impl Runtime {
    /// Buka vault sesuai konfigurasi (membuat folder bila belum ada).
    pub async fn open(cfg: MemoryConfig) -> Result<Self> {
        let llm = memory_llm::llm_from_config(&cfg);
        let embedder = memory_llm::embedder_from_config(&cfg);
        Self::open_with(cfg, llm, embedder).await
    }

    pub async fn open_with(
        cfg: MemoryConfig,
        llm: Arc<dyn LlmProvider>,
        embedder: Arc<dyn Embedder>,
    ) -> Result<Self> {
        Self::open_inner(cfg, llm, embedder, false).await
    }

    /// Seperti [`Runtime::open`] tetapi tetap membuka vault yang masih berisi
    /// database RocksDB v0.3 di `db/` (dipakai `engram vault migrate-v3`, yang
    /// mengisi `db-skv/` dari backup lalu mengarsipkan `db/`).
    pub async fn open_for_migration(cfg: MemoryConfig) -> Result<Self> {
        let llm = memory_llm::llm_from_config(&cfg);
        let embedder = memory_llm::embedder_from_config(&cfg);
        Self::open_for_migration_with(cfg, llm, embedder).await
    }

    /// [`Runtime::open_for_migration`] dengan provider yang diberikan pemanggil.
    pub async fn open_for_migration_with(
        cfg: MemoryConfig,
        llm: Arc<dyn LlmProvider>,
        embedder: Arc<dyn Embedder>,
    ) -> Result<Self> {
        Self::open_inner(cfg, llm, embedder, true).await
    }

    async fn open_inner(
        cfg: MemoryConfig,
        llm: Arc<dyn LlmProvider>,
        embedder: Arc<dyn Embedder>,
        allow_legacy: bool,
    ) -> Result<Self> {
        let vault = Vault::new(&cfg.vault.path);
        vault.init()?;
        if cfg.vault.engine != "mem"
            && let Some(old) = storage::apply_pending_rebuild(vault.root())?
        {
            tracing::info!(old = %old.display(), "database hasil `engram vault rebuild` dipasang; database lama boleh dihapus");
        }
        let store = match cfg.vault.engine.as_str() {
            "mem" => Store::memory(cfg.embedding.dimension, &cfg.index).await?,
            engine => {
                if engine == "rocksdb" {
                    tracing::warn!("vault.engine = \"rocksdb\" tidak didukung lagi (SurrealDB 4); dipakai \"surrealkv\"");
                } else if engine != "surrealkv" {
                    return Err(JobError::Invalid(format!("vault.engine tidak dikenal: {engine} (pakai \"surrealkv\" atau \"mem\")")));
                }
                if !allow_legacy && vault.needs_v3_migration() {
                    return Err(JobError::Invalid(legacy_vault_message(vault.root())));
                }
                Store::open(&vault.db_dir(), cfg.embedding.dimension, &cfg.index).await?
            }
        };
        Ok(Self::from_parts(cfg, store, llm, embedder, vault))
    }

    pub fn from_parts(
        cfg: MemoryConfig,
        store: Store,
        llm: Arc<dyn LlmProvider>,
        embedder: Arc<dyn Embedder>,
        vault: Vault,
    ) -> Self {
        let cfg = Arc::new(cfg);
        let pipeline = Pipeline::new(
            store.clone(),
            llm.clone(),
            embedder.clone(),
            cfg.clone(),
            vault.clone(),
        );
        let retriever = Retriever::new(store.clone(), embedder, llm, cfg.clone());
        Self {
            cfg,
            store,
            pipeline,
            retriever,
            vault,
            sync_lock: Arc::new(tokio::sync::Mutex::new(())),
            watch_lock: Arc::new(tokio::sync::Mutex::new(())),
            review_lock: Arc::new(tokio::sync::Mutex::new(())),
        }
    }

    pub async fn enqueue(&self, kind: &str, payload: Value, key: String) -> Result<Job> {
        let (job, _) = self
            .store
            .enqueue(&Job::new(kind, payload, key, None))
            .await?;
        Ok(job)
    }

    /// Jalankan satu job sesuai jenisnya.
    pub async fn run_job(&self, job: &Job) -> Result<Value> {
        let s = |k: &str| {
            job.payload[k]
                .as_str()
                .map(str::to_string)
                .ok_or_else(|| JobError::Invalid(format!("payload job {} tanpa '{k}'", job.kind)))
        };
        Ok(match job.kind.as_str() {
            PROCESS_SOURCE => json!(
                self.pipeline
                    .process_source(&s("source_id")?, Some(&job.id))
                    .await?
            ),
            PROMOTE_STREAM => json!(self.pipeline.promote_stream_item(&s("item_id")?).await?),
            CONSOLIDATE => json!(self.pipeline.consolidate(&s("subject")?).await?),
            DISTILL => json!(self.pipeline.distill(&s("subject")?).await?),
            VOICE => json!(self.pipeline.build_voice_profile(&s("subject")?).await?),
            COMPACT => json!(self.pipeline.compact(&s("subject")?).await?),
            EXPORT => json!(archive::export(self, None).await?.display().to_string()),
            AUTO_REVIEW => json!(watch::auto_review(self, &s("subject")?).await?),
            repo_bundle::REPO_IMPORT | repo_bundle::REPO_EXPORT => repo_bundle::run_job(self, &job.kind, &job.payload).await?,
            repo_hub::REPO_PUSH | repo_hub::REPO_PULL => repo_hub::run_job(self, &job.kind, &job.payload).await?,
            REVIEW => {
                let d = match job.payload["decision"].as_str() {
                    Some("approve") => Decision::Approve,
                    Some("keep_both" | "both") => Decision::KeepBoth,
                    _ => Decision::Reject,
                };
                json!(
                    self.pipeline
                        .resolve_review(
                            &s("review_id")?,
                            d,
                            job.payload["note"].as_str().map(str::to_string)
                        )
                        .await?
                )
            }
            other => {
                return Err(JobError::Invalid(format!(
                    "jenis job tidak dikenal: {other}"
                )));
            }
        })
    }

    /// Klaim & jalankan satu job. `Ok(false)` bila antrean kosong.
    pub async fn step(&self) -> Result<bool> {
        let job = match self.store.claim_job(&now_rfc3339(), None).await {
            Ok(Some(job)) => job,
            Ok(None) => return Ok(false),
            // Worker lain mengklaim job yang sama pada saat bersamaan: coba lagi nanti.
            Err(e) if e.is_retryable() => {
                tracing::debug!("klaim job bentrok, diulang");
                return Ok(false);
            }
            Err(e) => return Err(e.into()),
        };
        let started = std::time::Instant::now();
        let res = self.run_job(&job).await;
        let outcome = res.as_ref().map(|_| ()).map_err(|e| e.to_string());
        if let Err(e) = &outcome {
            tracing::warn!(job = %job.id, kind = %job.kind, attempt = job.attempts, error = %e, "job gagal");
        } else {
            tracing::info!(job = %job.id, kind = %job.kind, ms = started.elapsed().as_millis() as u64, "job selesai");
        }
        self.store.finish_job(&job, outcome.clone()).await?;
        if let Some(b) = &job.batch_id {
            match &outcome {
                Ok(()) => self.store.batch_incr(b, "done", None).await?,
                Err(e) if job.attempts >= job.max_attempts => {
                    self.store
                        .batch_incr(
                            b,
                            "failed",
                            Some(format!(
                                "{}: {e}",
                                job.payload["source_id"].as_str().unwrap_or("?")
                            )),
                        )
                        .await?
                }
                Err(_) => {}
            }
        }
        Ok(true)
    }

    /// Jalankan semua job yang siap sampai antrean kosong (untuk CLI & uji).
    pub async fn drain(&self) -> Result<u32> {
        let mut n = 0;
        while self.step().await? {
            n += 1;
        }
        Ok(n)
    }

    /// Worker paralel sampai `shutdown` bernilai true.
    pub async fn run_workers(&self, mut shutdown: Receiver<bool>) {
        let requeued = self.store.requeue_stale_jobs().await.unwrap_or(0);
        if requeued > 0 {
            tracing::info!(requeued, "job tertinggal diantre ulang");
        }
        let mut handles = Vec::new();
        for w in 0..self.cfg.pipeline.workers.max(1) {
            let rt = self.clone();
            let mut sd = shutdown.clone();
            handles.push(tokio::spawn(async move {
                loop {
                    if *sd.borrow() {
                        break;
                    }
                    match rt.step().await {
                        Ok(true) => continue,
                        Ok(false) => {}
                        Err(e) => tracing::error!(worker = w, error = %e, "worker error"),
                    }
                    tokio::select! {
                        _ = tokio::time::sleep(Duration::from_secs(2)) => {}
                        _ = sd.changed() => {}
                    }
                }
            }));
        }
        let _ = shutdown.changed().await;
        for h in handles {
            let _ = h.await;
        }
    }

    /// Cek singkat bahwa server embedding dan LLM (kedua peran) bisa dihubungi
    /// dan model yang dikonfigurasi tersedia (model `"auto"` dipilih ulang di sini).
    pub async fn check_backends(&self) -> std::result::Result<(), String> {
        let p = &self.pipeline;
        let llm = &self.cfg.llm;
        // Cek peran ringan bila servernya beda, atau modelnya beda (bisa hilang sendiri).
        let light_separate = llm.light_base_url.as_deref().is_some_and(|u| {
            !u.trim().is_empty() && u.trim_end_matches('/') != llm.base_url.trim_end_matches('/')
        }) || llm.light_model.trim() != llm.extract_model.trim();
        let emb_fut = async {
            p.embedder
                .embed_one("ping")
                .await
                .map(|_| ())
                .map_err(|e| format!("embedding: {e}"))
        };
        let llm_main_fut = async {
            p.llm
                .health(ModelRole::Extract)
                .await
                .map_err(|e| format!("llm (Extract): {e}"))
        };
        let llm_light_fut = async {
            if light_separate {
                p.llm
                    .health(ModelRole::Light)
                    .await
                    .map_err(|e| format!("llm (Light): {e}"))
            } else {
                Ok(())
            }
        };
        tokio::try_join!(emb_fut, llm_main_fut, llm_light_fut)?;
        Ok(())
    }

    /// Kembalikan satu sumber gagal ke antrean. `None` bila sumber tidak gagal.
    async fn requeue_source(&self, source: &Source, auto_retries: u64) -> Result<Option<String>> {
        if source.status != SourceStatus::Failed {
            return Ok(None);
        }
        self.store
            .patch(
                "source",
                &source.id,
                json!({"status": "pending", "error": null, "meta": {AUTO_RETRIES: auto_retries}}),
            )
            .await?;
        Ok(Some(self.pipeline.enqueue_process(source).await?))
    }

    /// Proses ulang satu sumber gagal (manual; menyetel ulang hitungan otomatis).
    pub async fn retry_source(&self, source_id: &str) -> Result<Option<String>> {
        let source = self
            .store
            .get_source(source_id)
            .await?
            .ok_or_else(|| JobError::Invalid(format!("sumber {source_id} tidak ada")))?;
        if source.status != SourceStatus::Failed {
            return Ok(None);
        }
        self.check_backends().await.map_err(|e| {
            JobError::Invalid(format!("server belum bisa dihubungi, coba lagi nanti: {e}"))
        })?;
        self.requeue_source(&source, 0).await
    }

    /// Antre ulang semua sumber gagal, hanya bila server LLM & embedding hidup.
    /// `auto`: dipanggil penjadwal — menghormati `retry_failed_max` per sumber.
    pub async fn retry_failed(&self, auto: bool) -> Result<RetryReport> {
        let sources = self.store.failed_sources(500).await?;
        let mut rep = RetryReport {
            failed: sources.len() as u32,
            ..Default::default()
        };
        if sources.is_empty() {
            return Ok(rep);
        }
        if let Err(e) = self.check_backends().await {
            rep.backend_error = Some(e);
            return Ok(rep);
        }
        let max = u64::from(self.cfg.schedule.retry_failed_max);
        for s in &sources {
            let done = s
                .meta
                .get(AUTO_RETRIES)
                .and_then(Value::as_u64)
                .unwrap_or(0);
            if auto && done >= max {
                rep.exhausted += 1;
                continue;
            }
            let next = if auto { done + 1 } else { 0 };
            if self.requeue_source(s, next).await?.is_some() {
                rep.requeued += 1;
            }
        }
        Ok(rep)
    }

    /// Antrekan pekerjaan berkala yang jatuh tempo (idempoten per periode).
    pub async fn schedule_due(&self) -> Result<u32> {
        let sc = &self.cfg.schedule;
        let now = chrono::Utc::now().timestamp() as u64;
        let mut n = 0;
        let bucket = |hours: u64| now / (hours.max(1) * 3600);
        for subject in self.store.list_subjects().await? {
            for (kind, hours) in [
                (CONSOLIDATE, sc.consolidate_hours),
                (DISTILL, sc.distill_hours),
                (VOICE, sc.voice_hours),
                (COMPACT, sc.compact_hours),
            ] {
                if hours == 0 {
                    continue;
                }
                let key = format!("{kind}:{}:{}", subject.id, bucket(hours));
                let (_, created) = self
                    .store
                    .enqueue(&Job::new(kind, json!({"subject": subject.id}), key, None))
                    .await?;
                n += u32::from(created);
            }
        }
        let (_, created) = self
            .store
            .enqueue(&Job::new(
                EXPORT,
                json!({}),
                format!("export:{}", bucket(sc.export_hours)),
                None,
            ))
            .await?;
        n += u32::from(created);
        Ok(n)
    }

    pub async fn run_scheduler(&self, mut shutdown: Receiver<bool>) {
        let retry_every = Duration::from_secs(self.cfg.schedule.retry_failed_minutes * 60);
        let mut last_retry: Option<std::time::Instant> = None;
        let mut last_sync: Option<std::time::Instant> = None;
        let mut last_repo_share: Option<std::time::Instant> = None;
        let mut last_session_sync: Option<std::time::Instant> = None;
        let started = std::time::Instant::now();
        loop {
            if let Err(e) = self.schedule_due().await {
                tracing::error!(error = %e, "scheduler error");
            }
            if !retry_every.is_zero() && last_retry.is_none_or(|t| t.elapsed() >= retry_every) {
                last_retry = Some(std::time::Instant::now());
                match self.retry_failed(true).await {
                    Ok(r) if r.backend_error.is_some() => {
                        tracing::info!(
                            failed = r.failed,
                            error = r.backend_error.as_deref().unwrap_or(""),
                            "sumber gagal menunggu server LLM/embedding"
                        )
                    }
                    Ok(r) if r.requeued + r.exhausted > 0 => tracing::info!(
                        requeued = r.requeued,
                        exhausted = r.exhausted,
                        "sumber gagal diproses ulang"
                    ),
                    Ok(_) => {}
                    Err(e) => tracing::error!(error = %e, "proses ulang otomatis gagal"),
                }
            }
            self.sync_if_due(&mut last_sync).await;
            self.repo_share_if_due(&mut last_repo_share).await;
            self.session_sync_if_due(&mut last_session_sync).await;
            if started.elapsed() >= STORAGE_COMPACT_WARMUP {
                self.storage_compact_if_due().await;
            }
            // Tiap menit: pengaturan sync bisa diubah dari UI kapan saja.
            let tick = if retry_every.is_zero() {
                Duration::from_secs(60)
            } else {
                retry_every.min(Duration::from_secs(60))
            };
            tokio::select! {
                _ = tokio::time::sleep(tick) => {}
                _ = shutdown.changed() => break,
            }
        }
    }

    /// Impor sesi dari session store client tanpa hook (`schedule.session_sync_secs`, 0 = mati).
    async fn session_sync_if_due(&self, last: &mut Option<std::time::Instant>) {
        let secs = self.cfg.schedule.session_sync_secs;
        if secs == 0 || last.is_some_and(|t| t.elapsed() < Duration::from_secs(secs)) {
            return;
        }
        *last = Some(std::time::Instant::now());
        let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(std::path::PathBuf::from) else { return };
        let readers = memory_import::adapters::agent::readers(&home);
        let opts = memory_import::adapters::agent::SyncOpts { max_turns: self.cfg.schedule.session_sync_max_turns.max(1), ..Default::default() };
        match memory_import::adapters::agent::sync_sessions(&self.pipeline, self.vault.root(), &self.cfg.vault.default_subject, &readers, &opts).await {
            Ok(r) if r.turns > 0 => tracing::info!(sessions = r.sessions, turns = r.turns, more = r.more, "sesi dari session store client diimpor"),
            Ok(_) => {}
            Err(e) => tracing::warn!(error = %e, "impor session store gagal"),
        }
    }

    /// Sinkronisasi otomatis bila folder sync atau server sync diatur dan intervalnya sudah lewat.
    async fn sync_if_due(&self, last: &mut Option<std::time::Instant>) {
        let s = sync::load_settings(&self.vault);
        if (s.dir.is_none() && s.server.is_none())
            || s.interval_minutes == 0
            || last.is_some_and(|t| t.elapsed() < Duration::from_secs(s.interval_minutes * 60))
        {
            return;
        }
        *last = Some(std::time::Instant::now());
        match sync::sync_now(self).await {
            Ok(r) => {
                if r.pushed || !r.pulled_from.is_empty() {
                    tracing::info!(from = ?r.pulled_from, added = r.added, updated = r.updated, pushed = r.pushed, "sinkronisasi selesai");
                }
                for w in &r.warnings {
                    tracing::warn!("sinkronisasi: {w}");
                }
            }
            Err(e) => tracing::warn!(error = %e, "sinkronisasi gagal"),
        }
    }

    /// Pemadatan fisik database bila jatuh tempo. Waktu terakhir disimpan di vault
    /// (`storage_compact.json`) agar jadwalnya tetap berlaku walau aplikasi sering ditutup.
    pub async fn storage_compact_if_due(&self) {
        let hours = self.cfg.schedule.storage_compact_hours;
        if hours == 0 {
            return;
        }
        let marker = self.vault.root().join(STORAGE_COMPACT_FILE);
        let last = std::fs::read(&marker)
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .and_then(|v| v["at"].as_str().and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok()));
        if last.is_some_and(|t| chrono::Utc::now().signed_duration_since(t) < chrono::Duration::hours(hours as i64)) {
            return;
        }
        let before = storage::dir_size(&self.vault.db_dir());
        let t0 = std::time::Instant::now();
        match self.store.compact_storage().await {
            Ok(()) => {
                let after = storage::dir_size(&self.vault.db_dir());
                tracing::info!(before_bytes = before, after_bytes = after, secs = t0.elapsed().as_secs(), "pemadatan storage selesai");
                let body = json!({"at": memory_core::ids::now_rfc3339(), "before_bytes": before, "after_bytes": after});
                if let Err(e) = std::fs::write(&marker, body.to_string()) {
                    tracing::warn!(error = %e, "gagal mencatat waktu pemadatan storage");
                }
            }
            Err(e) => tracing::warn!(error = %e, "pemadatan storage gagal"),
        }
    }

    /// Periksa berkala repo yang berbagi memori lewat `.engram/` (impor bila berubah, ekspor).
    async fn repo_share_if_due(&self, last: &mut Option<std::time::Instant>) {
        let minutes = self.cfg.repo_share.interval_minutes;
        if !self.cfg.repo_share.enabled || minutes == 0 || last.is_some_and(|t| t.elapsed() < Duration::from_secs(minutes * 60)) {
            return;
        }
        *last = Some(std::time::Instant::now());
        match repo_hub::schedule_due(self).await {
            Ok(n) if n > 0 => tracing::info!(jobs = n, "memori repo bersama diantrekan"),
            Ok(_) => {}
            Err(e) => tracing::warn!(error = %e, "pemeriksaan memori repo bersama gagal"),
        }
    }

    pub async fn job_summary(&self) -> Result<Value> {
        let mut out = serde_json::Map::new();
        for st in [JobStatus::Queued, JobStatus::Running, JobStatus::Failed] {
            let jobs = self.store.list_jobs(Some(st), 200).await?;
            out.insert(format!("{st:?}").to_lowercase(), json!(jobs.len()));
        }
        Ok(Value::Object(out))
    }

    /// Pantau perubahan di semua folder penting secara berkala.
    pub async fn watch_folders(&self, mut shutdown: Receiver<bool>) {
        let poll_secs = self.cfg.schedule.watch_poll_secs;
        if poll_secs == 0 {
            return;
        }
        loop {
            match watch::scan_all(self, None, false, 3).await {
                Ok(outcomes) => {
                    for o in outcomes {
                        if let Some(err) = &o.error {
                            tracing::warn!(folder = %o.label, error = %err, "pemindaian folder penting gagal");
                        } else if o.changed {
                            tracing::info!(
                                folder = %o.label,
                                added = o.added,
                                modified = o.modified,
                                removed = o.removed,
                                source = o.source_id.as_deref().unwrap_or(""),
                                "perubahan folder penting di-ingest ke memori"
                            );
                        }
                    }
                }
                Err(e) => tracing::warn!(error = %e, "pemantau folder penting gagal"),
            }
            if watch::find_agy_cli().is_some()
                && let Ok(subjects) = self.store.list_subjects().await
            {
                for sub in subjects {
                    let has_open = self
                        .store
                        .list_reviews(&sub.id, ReviewStatus::Open, None, 1)
                        .await
                        .is_ok_and(|r| !r.is_empty());
                    if has_open {
                        match watch::auto_review(self, &sub.id).await {
                            Ok(rep) if rep.resolved > 0 => {
                                tracing::info!(
                                    subject = %sub.id,
                                    resolved = rep.resolved,
                                    approved = rep.approved,
                                    kept_both = rep.kept_both,
                                    rejected = rep.rejected,
                                    "review otomatis via agy CLI selesai"
                                );
                            }
                            Ok(_) => {}
                            Err(e) => {
                                tracing::debug!(subject = %sub.id, error = %e, "review otomatis dilewati");
                            }
                        }
                    }
                }
            }
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(poll_secs.max(5))) => {}
                _ = shutdown.changed() => break,
            }
        }
    }
}

#[cfg(test)]
mod tests;
