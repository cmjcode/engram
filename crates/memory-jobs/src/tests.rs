use std::sync::Arc;

use memory_core::MemoryConfig;
use memory_core::model::{ImportBatch, SourceKind};
use memory_extract::Vault;
use memory_extract::ingest::IngestDoc;
use memory_llm::mock::{ScriptedLlm, last_user};
use memory_llm::{ChatRequest, HashEmbedder};
use serde_json::json;

use crate::Runtime;

const DIM: usize = 128;

fn llm(req: &ChatRequest) -> memory_llm::Result<String> {
    let user = last_user(req);
    Ok(match req.task.as_str() {
        "segment" => {
            let n = user.lines().filter(|l| l.starts_with('[')).count();
            json!({"segments": (0..n).map(|i| json!({"start": i, "end": i, "significance": 0.9})).collect::<Vec<_>>()}).to_string()
        }
        "extract" => {
            json!({"title": "cerita", "summary": "ringkas", "entities": [{"name": "Budi", "kind": "person", "is_self": true}]}).to_string()
        }
        _ => json!({"text": "ok"}).to_string(),
    })
}

async fn rt(dir: &std::path::Path) -> Runtime {
    let mut cfg = MemoryConfig::for_tests(DIM);
    cfg.vault.path = dir.to_path_buf();
    Runtime::open_with(cfg, Arc::new(ScriptedLlm::new(llm)), Arc::new(HashEmbedder::new(DIM))).await.unwrap()
}

#[tokio::test]
async fn batch_progress_scheduler_and_encrypted_backup_roundtrip() {
    let d1 = tempfile::tempdir().unwrap();
    let r = rt(d1.path()).await;
    let batch = ImportBatch {
        id: "b1".into(),
        subject: "budi".into(),
        label: "uji".into(),
        total: 0,
        done: 0,
        failed: 0,
        duplicates: 0,
        failures: vec![],
        created_at: memory_core::ids::now_rfc3339(),
        updated_at: String::new(),
    };
    r.store.put_batch(&batch).await.unwrap();
    for i in 0..3 {
        r.pipeline
            .ingest(IngestDoc {
                subject: "budi".into(),
                kind: SourceKind::Memoir,
                text: format!("Cerita nomor {i}: waktu kecil saya tinggal di rumah kayu dekat sungai bersama simbah di desa {i}."),
                batch_id: Some("b1".into()),
                ..Default::default()
            })
            .await
            .unwrap();
        r.store.batch_incr("b1", "total", None).await.unwrap();
    }
    assert_eq!(r.drain().await.unwrap(), 3);
    let b = r.store.get_batch("b1").await.unwrap().unwrap();
    assert_eq!((b.total, b.done, b.failed), (3, 3, 0));
    let eps = r.store.count_episodes("budi").await.unwrap();
    assert_eq!(eps, 3);

    // Scheduler idempoten dalam satu periode.
    assert!(r.schedule_due().await.unwrap() > 0);
    assert_eq!(r.schedule_due().await.unwrap(), 0);
    r.drain().await.unwrap();

    // Ekspor + backup terenkripsi.
    use age::secrecy::ExposeSecret;
    let id = age::x25519::Identity::generate();
    let id_path = d1.path().join("key.txt");
    std::fs::write(&id_path, id.to_string().expose_secret()).unwrap();
    let out = crate::archive::backup(&r, &d1.path().join("backup.tar.gz"), Some(&id.to_public().to_string())).await.unwrap();
    assert!(out.to_string_lossy().ends_with(".age"));
    let head = std::fs::read(&out).unwrap();
    assert!(head.starts_with(b"age-encryption.org/v1"));

    // Restore ke vault baru.
    let d2 = tempfile::tempdir().unwrap();
    let r2 = rt(d2.path()).await;
    let rep = crate::archive::restore(&r2, &out, Some(&id_path)).await.unwrap();
    assert!(rep.rows > 0 && rep.source_files >= 3, "{rep:?}");
    assert_eq!(r2.store.count_episodes("budi").await.unwrap(), 3);
    let hits = r2.retriever.recall(&memory_retrieve::RecallQuery::new("budi", "rumah kayu dekat sungai")).await.unwrap();
    assert!(hits.found && !hits.episodes.is_empty(), "embedding harus dihitung ulang setelah restore");
    // Ekspor berisi markdown yang bisa dibaca manusia.
    let exp = crate::archive::export(&r2, None).await.unwrap();
    assert!(exp.join("manifest.json").exists());
    assert!(exp.join("markdown/budi/README.md").exists());
    let _ = Vault::new(d2.path());
}

#[tokio::test]
async fn failed_sources_are_retried_only_when_backends_are_up() {
    use memory_core::model::SourceStatus;
    use std::sync::atomic::{AtomicBool, Ordering};

    /// Embedder yang bisa "dimatikan" seperti server TEI yang mati.
    struct FlakyEmbedder(Arc<AtomicBool>, HashEmbedder);
    #[async_trait::async_trait]
    impl memory_llm::Embedder for FlakyEmbedder {
        async fn embed(&self, texts: &[String]) -> memory_llm::Result<Vec<Vec<f32>>> {
            if self.0.load(Ordering::SeqCst) {
                return Err(memory_llm::LlmError::Other("server embedding mati".into()));
            }
            self.1.embed(texts).await
        }
        fn dimension(&self) -> usize {
            DIM
        }
    }

    let down = Arc::new(AtomicBool::new(true));
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = MemoryConfig::for_tests(DIM);
    cfg.vault.path = dir.path().to_path_buf();
    cfg.schedule.retry_failed_max = 1;
    let embedder = FlakyEmbedder(down.clone(), HashEmbedder::new(DIM));
    let r = Runtime::open_with(cfg, Arc::new(ScriptedLlm::new(llm)), Arc::new(embedder)).await.unwrap();

    let out = r
        .pipeline
        .ingest(IngestDoc {
            subject: "budi".into(),
            kind: SourceKind::Memoir,
            text: "Waktu kecil saya tinggal di rumah kayu dekat sungai bersama simbah di desa.".into(),
            ..Default::default()
        })
        .await
        .unwrap();
    let id = out.source.id.clone();
    // Sumber yang gagal di versi lama / karena server mati.
    let fail = |r: Runtime, id: String| async move {
        r.store.set_source_status(&id, SourceStatus::Failed, Some("http: server mati".into())).await.unwrap()
    };
    fail(r.clone(), id.clone()).await;
    let status = |r: Runtime, id: String| async move { r.store.get_source(&id).await.unwrap().unwrap() };
    assert_eq!(status(r.clone(), id.clone()).await.status, SourceStatus::Failed);

    // Server masih mati: tidak ada yang diantre, jatah otomatis tidak terpakai.
    let rep = r.retry_failed(true).await.unwrap();
    assert_eq!((rep.failed, rep.requeued), (1, 0));
    assert!(rep.backend_error.is_some());
    assert!(r.retry_source(&id).await.is_err(), "manual juga menolak bila server mati");
    assert_eq!(status(r.clone(), id.clone()).await.status, SourceStatus::Failed);

    // Server mati lagi saat diproses: jatah otomatis (1) habis.
    down.store(false, Ordering::SeqCst);
    assert_eq!(r.retry_failed(true).await.unwrap().requeued, 1);
    let s = status(r.clone(), id.clone()).await;
    assert_eq!((s.status, s.meta["auto_retries"].as_u64()), (SourceStatus::Pending, Some(1)));
    fail(r.clone(), id.clone()).await;
    let rep = r.retry_failed(true).await.unwrap();
    assert_eq!((rep.requeued, rep.exhausted), (0, 1));

    // Manual tetap bisa, lalu sumber selesai diproses.
    assert!(r.retry_source(&id).await.unwrap().is_some());
    r.drain().await.unwrap();
    let s = status(r.clone(), id.clone()).await;
    assert!(matches!(s.status, SourceStatus::Done | SourceStatus::Skipped), "{:?} {:?}", s.status, s.error);
    assert_eq!(s.meta["auto_retries"].as_u64(), Some(0));
    assert!(r.retry_source(&id).await.unwrap().is_none(), "sumber yang tidak gagal tidak diantre");
}

#[tokio::test]
async fn two_computers_sync_through_shared_folder() {
    use crate::sync::{self, SyncSettings};

    let drive = tempfile::tempdir().unwrap();
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (a, b) = (rt(da.path()).await, rt(db.path()).await);
    let setup = |r: &Runtime, name: &str| {
        let s = sync::save_settings(
            &r.vault,
            SyncSettings { dir: Some(drive.path().to_path_buf()), interval_minutes: 0, device_name: Some(name.into()), server: None },
        )
        .unwrap();
        sync::set_passphrase(&r.vault, Some("rahasia-keluarga")).unwrap();
        s
    };
    let ingest = |r: Runtime, text: &'static str| async move {
        r.pipeline
            .ingest(IngestDoc { subject: "budi".into(), kind: SourceKind::Memoir, text: text.into(), ..Default::default() })
            .await
            .unwrap();
        r.drain().await.unwrap();
    };

    // Folder Drive kosong dipakai langsung.
    assert_eq!(setup(&a, "Laptop").dir.unwrap(), drive.path());
    setup(&b, "PC kantor");
    ingest(a.clone(), "Waktu kecil saya tinggal di rumah kayu dekat sungai bersama simbah di desa.").await;

    // A mengunggah; snapshot terenkripsi, tidak ada teks polos di folder Drive.
    let ra = sync::sync_now(&a).await.unwrap();
    assert!(ra.pushed && ra.source_files_out >= 1, "{ra:?}");
    let devs = sync::status(&a).devices;
    assert_eq!(devs.len(), 1);
    assert!(devs[0].encrypted && devs[0].this_device);
    for e in walk(drive.path()) {
        let bytes = std::fs::read(&e).unwrap();
        if e.to_string_lossy().contains("snapshot") {
            assert!(bytes.starts_with(b"age-encryption.org/v1"), "{}", e.display());
        }
    }

    // B menarik data A dan bisa langsung mencarinya (embedding dihitung di B).
    let rb = sync::sync_now(&b).await.unwrap();
    assert_eq!(rb.pulled_from, vec!["Laptop".to_string()], "{rb:?}");
    assert!(rb.added > 0 && rb.embedded > 0 && rb.pending_embed == 0, "{rb:?}");
    assert_eq!(b.store.count_episodes("budi").await.unwrap(), 1);
    let hits = b.retriever.recall(&memory_retrieve::RecallQuery::new("budi", "rumah kayu dekat sungai")).await.unwrap();
    assert!(hits.found, "embedding harus ada setelah sync");

    // B menambah cerita; A menerimanya. Data A tidak hilang.
    ingest(b.clone(), "Tahun 1998 saya merantau ke Jakarta dan bekerja di pabrik tekstil di Tangerang.").await;
    sync::sync_now(&b).await.unwrap();
    let ra = sync::sync_now(&a).await.unwrap();
    assert_eq!(ra.pulled_from, vec!["PC kantor".to_string()], "{ra:?}");
    assert_eq!(a.store.count_episodes("budi").await.unwrap(), 2);
    assert_eq!(b.store.count_episodes("budi").await.unwrap(), 2);

    // B menarik snapshot A yang isinya sudah sama: tidak ada record yang ditimpa.
    let same = sync::sync_now(&b).await.unwrap();
    assert_eq!(same.pulled_from.len(), 1, "{same:?}");
    assert_eq!((same.added, same.updated, same.embedded), (0, 0, 0), "{same:?}");

    // Tanpa perubahan: tidak ada yang diunggah atau ditarik ulang.
    let again = sync::sync_now(&a).await.unwrap();
    let again_b = sync::sync_now(&b).await.unwrap();
    assert!(!again_b.pushed && again_b.pulled_from.is_empty() && again_b.added + again_b.updated == 0, "{again_b:?} {again:?}");

    // Komputer ketiga dengan kata sandi salah: ditolak dengan pesan jelas, data tidak tercampur.
    let dc = tempfile::tempdir().unwrap();
    let c = rt(dc.path()).await;
    sync::save_settings(
        &c.vault,
        SyncSettings { dir: Some(drive.path().to_path_buf()), interval_minutes: 0, device_name: None, server: None },
    )
    .unwrap();
    sync::set_passphrase(&c.vault, Some("kata-sandi-lain")).unwrap();
    let rc = sync::sync_now(&c).await.unwrap();
    assert!(rc.pulled_from.is_empty() && rc.warnings.iter().any(|w| w.contains("tidak cocok")), "{rc:?}");
    assert_eq!(c.store.count_episodes("budi").await.unwrap(), 0);
    assert!(sync::set_passphrase(&c.vault, Some("pendek")).is_err());
}

#[tokio::test]
async fn repo_bundle_roundtrip_distilled_import_and_lesson_promotion() {
    use memory_core::model::{Evidence, Lesson, LessonKind};
    let d1 = tempfile::tempdir().unwrap();
    let r = rt(d1.path()).await;
    r.pipeline.ensure_subject("budi", Some("Budi")).await.unwrap();
    let now = memory_core::ids::now_rfc3339();
    let mk = |project: &str, title: &str, n: u32| Lesson {
        id: memory_extract::det_id(&["lesson", "budi", project, &Lesson::title_key_of(title)]),
        subject: "budi".into(),
        project: Some(project.into()),
        kind: LessonKind::Convention,
        title: title.into(),
        title_key: Lesson::title_key_of(title),
        detail: String::new(),
        occurrences: n,
        evidence: vec![Evidence { episode_id: format!("ep-{project}"), quote: String::new() }],
        status: "active".into(),
        promoted_to: None,
        archived_reason: None,
        curated_at: None,
        created_at: now.clone(),
        updated_at: now.clone(),
        ..Default::default()
    };
    r.store.put_lesson(&mk("api-a", "Jangan commit tanpa diminta", 2)).await.unwrap();
    r.store.put_lesson(&mk("api-b", "Jangan commit tanpa diminta!", 2)).await.unwrap();
    r.store.put_lesson(&mk("api-a", "Pakai cargo test -p", 1)).await.unwrap();

    // Impor terdistilasi tanpa LLM: episode langsung jadi, duplikat terdeteksi.
    let doc = || memory_extract::ingest::DistilledDoc {
        subject: "budi".into(),
        title: "Arsitektur api-a".into(),
        summary: "Pakai Postgres".into(),
        text: "api-a memakai Postgres 16 dan Redis untuk cache sesi.".into(),
        project: Some("api-a".into()),
        original_name: None,
        meta: json!({}),
    };
    let o1 = r.pipeline.ingest_distilled(doc()).await.unwrap();
    assert!(!o1.duplicate && o1.episode_id.is_some());
    assert!(r.pipeline.ingest_distilled(doc()).await.unwrap().duplicate);
    let ep = r.store.get_episode(o1.episode_id.as_deref().unwrap()).await.unwrap().unwrap();
    assert_eq!(ep.project.as_deref(), Some("api-a"));
    assert_eq!(ep.title, "Arsitektur api-a");

    // Pelajaran lintas proyek yang berulang -> kandidat prinsip (pending review).
    let rep = r.pipeline.distill("budi").await.unwrap();
    assert_eq!(rep.lessons_promoted, 1, "{rep:?}");
    let ps = r.store.list_principles("budi", None).await.unwrap();
    assert!(ps.iter().any(|p| p.statement.starts_with("Jangan commit") && p.status == memory_core::model::ReflectiveStatus::PendingReview));
    assert!(r.store.list_lessons("budi", &[], None, 50).await.unwrap().iter().filter(|l| l.promoted_to.is_some()).count() == 2);

    // Ekspor bundel repo lalu impor ke vault lain.
    let repo = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(repo.path().join(".git")).unwrap();
    let ex = crate::repo_bundle::export_repo(&r, "budi", repo.path(), Some("api-a")).await.unwrap();
    assert_eq!(ex.lessons, 2);
    assert!(repo.path().join(".engram/manifest.json").exists() && repo.path().join(".engram/README.md").exists());
    let d2 = tempfile::tempdir().unwrap();
    let r2 = rt(d2.path()).await;
    r2.pipeline.ensure_subject("budi", Some("Budi")).await.unwrap();
    let im = crate::repo_bundle::import_repo(&r2, "budi", repo.path(), None).await.unwrap();
    assert_eq!((im.project.as_str(), im.lessons_new, im.lessons_merged), ("api-a", 2, 0));
    let im2 = crate::repo_bundle::import_repo(&r2, "budi", repo.path(), None).await.unwrap();
    assert_eq!((im2.lessons_new, im2.lessons_merged), (0, 2));
    let l = r2.store.list_lessons("budi", &["api-a".into()], None, 10).await.unwrap();
    assert_eq!(l.len(), 2);
    assert!(l.iter().all(|x| x.promoted_to.is_none() && x.subject == "budi"));
}

fn walk(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        if e.path().is_dir() {
            out.extend(walk(&e.path()));
        } else {
            out.push(e.path());
        }
    }
    out
}

#[test]
fn merge_unions_id_lists_and_converges() {
    use crate::sync::{merge, same};
    let a = json!({"id": "e1", "name": "Budi", "episode_ids": ["x", "y"], "mention_count": 2, "error": null});
    let b = json!({"id": "e1", "name": "Budi", "episode_ids": ["x", "z"], "mention_count": 3});
    // Masing-masing komputer menggabung dari sisinya; hasilnya setara.
    let on_a = merge(&a, &b);
    let on_b = merge(&b, &a);
    assert!(same(&on_a, &on_b), "{on_a} vs {on_b}");
    assert_eq!(on_a["mention_count"], 3);
    assert_eq!(on_a["episode_ids"].as_array().unwrap().len(), 3);
    // null sama dengan field tidak ada.
    assert!(same(&json!({"id": "s", "error": null}), &json!({"id": "s"})));
}

#[test]
fn newer_local_wins_scalars_but_keeps_remote_list_items() {
    use crate::sync::{local_is_newer, merge};
    // Lokal: hasil merge kurasi (status merged, updated_at baru). Remote: versi lama tanpa updated_at.
    let local = json!({"id": "e1", "status": "merged", "merged_into": "e0", "episode_ids": ["x"], "updated_at": "2026-11-30T08:00:00Z"});
    let remote = json!({"id": "e1", "status": "confirmed", "episode_ids": ["x", "y"]});
    assert!(local_is_newer(&local, &remote));
    assert!(!local_is_newer(&remote, &local));
    let row = merge(&remote, &local);
    assert_eq!(row["status"], "merged");
    assert_eq!(row["merged_into"], "e0");
    assert_eq!(row["episode_ids"].as_array().unwrap().len(), 2);
    // Keduanya punya updated_at: yang lebih baru menang.
    let older = json!({"id": "e1", "status": "confirmed", "updated_at": "2026-11-01T00:00:00Z"});
    assert!(local_is_newer(&local, &older));
    assert!(!local_is_newer(&older, &local));
    // Keduanya tanpa updated_at: aturan lama (tarikan menang).
    assert!(!local_is_newer(&json!({"id": "a"}), &json!({"id": "a"})));
}

#[tokio::test]
async fn remap_projects_dry_run_then_apply() {
    use crate::remap::{RemapPlan, remap_projects};
    let d = tempfile::tempdir().unwrap();
    let r = rt(d.path()).await;
    let out = r
        .pipeline
        .ingest(IngestDoc {
            subject: "budi".into(),
            kind: SourceKind::AgentConversation,
            title: "Diingat agent: antigravity:T".into(),
            text: "Budi menambah filter unit pada laporan panen di api-trans-panen.".into(),
            project: Some("T".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    r.pipeline.process_source(&out.source.id, None).await.unwrap();
    let eps = r.store.list_episodes("budi", &memory_store::EpisodeFilter { limit: 10, ..Default::default() }).await.unwrap();
    assert!(!eps.is_empty());
    assert!(eps.iter().all(|e| e.project.as_deref() == Some("T")));

    let mut plan = RemapPlan { subject: "budi".into(), ..Default::default() };
    for e in &eps {
        plan.episodes.insert(e.id.clone(), Some("api-trans-panen".into()));
    }
    plan.sources.insert(out.source.id.clone(), Some("api-trans-panen".into()));
    plan.episodes.insert("01tidakada".into(), Some("x".into()));
    plan.tags.insert("api-trans-panen".into(), vec!["#VOLTUNES".into()]);

    let dry = remap_projects(&r, &plan, false).await.unwrap();
    assert_eq!(dry.changes.len(), eps.len() + 1);
    assert_eq!(dry.missing, vec!["episode:01tidakada".to_string()]);
    let still = r.store.get_episode(&eps[0].id).await.unwrap().unwrap();
    assert_eq!(still.project.as_deref(), Some("T"), "uji coba tidak menulis");
    assert!(r.store.get_project_meta("budi", "api-trans-panen").await.unwrap().is_none());

    let done = remap_projects(&r, &plan, true).await.unwrap();
    assert!(done.applied);
    let moved = r.store.get_episode(&eps[0].id).await.unwrap().unwrap();
    assert_eq!(moved.project.as_deref(), Some("api-trans-panen"));
    let src = r.store.get_source(&out.source.id).await.unwrap().unwrap();
    assert_eq!(src.project.as_deref(), Some("api-trans-panen"));
    assert_eq!(r.store.get_project_meta("budi", "api-trans-panen").await.unwrap().unwrap().tags, vec!["VOLTUNES".to_string()]);

    // Idempoten: menjalankan ulang tidak mengubah apa pun.
    let again = remap_projects(&r, &plan, true).await.unwrap();
    assert!(again.changes.is_empty() && again.tagged.is_empty());

    // Subjek lain tidak tersentuh, nama proyek kosong ditolak.
    let other = RemapPlan { subject: "lain".into(), episodes: [(eps[0].id.clone(), Some("Z".to_string()))].into(), ..Default::default() };
    assert_eq!(remap_projects(&r, &other, true).await.unwrap().missing.len(), 1);
    let bad = RemapPlan { subject: "budi".into(), episodes: [(eps[0].id.clone(), Some(" ".to_string()))].into(), ..Default::default() };
    assert!(remap_projects(&r, &bad, false).await.is_err());

    // `null` mengosongkan proyek (sumber di folder temp tanpa proyek).
    let clear = RemapPlan { subject: "budi".into(), sources: [(out.source.id.clone(), None)].into(), ..Default::default() };
    assert_eq!(remap_projects(&r, &clear, true).await.unwrap().changes.len(), 1);
    assert_eq!(r.store.get_source(&out.source.id).await.unwrap().unwrap().project, None);
}

#[tokio::test]
async fn v3_rocksdb_vault_is_refused_then_migrated_from_backup() {
    // Vault sumber (v0.4) dengan satu subjek, lalu backup logis (format yang sama dengan v0.3).
    let src = tempfile::tempdir().unwrap();
    let r = rt(src.path()).await;
    r.store.upsert("subject", "uji", &json!({"name": "Subjek Uji", "created_at": "2026-11-12T00:00:00Z"}), None).await.unwrap();
    let backup = crate::archive::backup(&r, &src.path().join("v3.tar.gz"), None).await.unwrap();

    // Vault tujuan berisi RocksDB v0.3 di db/ (cukup berkas CURRENT).
    let dst = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dst.path().join("db")).unwrap();
    std::fs::write(dst.path().join("db/CURRENT"), "MANIFEST-000001\n").unwrap();
    let mut cfg = MemoryConfig::for_tests(DIM);
    cfg.vault.path = dst.path().to_path_buf();
    cfg.vault.engine = "surrealkv".into();
    let mk = || {
        (
            Arc::new(ScriptedLlm::new(llm)) as Arc<dyn memory_llm::LlmProvider>,
            Arc::new(HashEmbedder::new(DIM)) as Arc<dyn memory_llm::Embedder>,
        )
    };

    let (l, e) = mk();
    let err = Runtime::open_with(cfg.clone(), l, e).await.err().expect("vault v0.3 harus ditolak").to_string();
    assert!(err.contains("migrate-v3"), "{err}");

    let (l, e) = mk();
    let m = Runtime::open_for_migration_with(cfg.clone(), l, e).await.unwrap();
    let rep = crate::archive::migrate_v3(&m, &backup, None).await.unwrap();
    assert!(rep.restore.rows >= 1);
    assert!(rep.archived_legacy_db.as_ref().is_some_and(|p| p.join("CURRENT").exists()));
    assert!(!dst.path().join("db").exists());
    assert!(m.store.list_subjects().await.unwrap().iter().any(|s| s.id == "uji"));
    drop(m);

    // Setelah migrasi vault terbuka normal; "rocksdb" lama diterima sebagai alias.
    cfg.vault.engine = "rocksdb".into();
    let mut opened = None;
    for _ in 0..50 {
        let (l, e) = mk();
        match Runtime::open_with(cfg.clone(), l, e).await {
            Ok(r) => {
                opened = Some(r);
                break;
            }
            Err(e) if e.to_string().to_lowercase().contains("lock") => tokio::time::sleep(std::time::Duration::from_millis(100)).await,
            Err(e) => panic!("{e}"),
        }
    }
    assert!(opened.unwrap().store.list_subjects().await.unwrap().iter().any(|s| s.id == "uji"));
}

#[test]
fn entity_rename_survives_sync_against_a_newer_mention_bump() {
    use crate::sync::{local_is_newer, merge, reconcile_entity};
    // Perangkat A: pengguna mengganti nama (curated_at), lalu sync belakangan.
    let a = json!({"id": "e1", "name": "Sukarno", "aliases": ["Pak Karno"], "kind": "person", "status": "confirmed",
                   "mention_count": 2, "curated_at": "2026-11-30T08:00:00Z", "updated_at": "2026-11-30T08:00:00Z",
                   "alias_keys": ["pak karno", "sukarno"]});
    // Perangkat B: belum tahu rename, tetapi pipeline baru menaikkan mention_count (updated_at lebih baru).
    let b = json!({"id": "e1", "name": "Pak Karno", "aliases": ["Karno"], "kind": "person", "status": "confirmed",
                   "mention_count": 5, "updated_at": "2026-11-30T09:00:00Z", "alias_keys": ["karno", "pak karno"]});
    for (local, remote) in [(&a, &b), (&b, &a)] {
        let mut row = if local_is_newer(local, remote) { merge(remote, local) } else { merge(local, remote) };
        reconcile_entity(local, remote, &mut row);
        assert_eq!(row["name"], "Sukarno", "rename menang di kedua arah: {row}");
        assert_eq!(row["mention_count"], 5);
        let aliases: Vec<&str> = row["aliases"].as_array().unwrap().iter().filter_map(|v| v.as_str()).collect();
        assert!(aliases.contains(&"Pak Karno") && aliases.contains(&"Karno"), "{aliases:?}");
        assert!(!aliases.contains(&"Sukarno"), "nama tidak ikut jadi alias");
        assert_eq!(row["alias_keys"], json!(["karno", "pak karno", "sukarno"]));
    }
}

#[test]
fn merged_entity_stays_merged_and_removed_alias_stays_removed_after_sync() {
    use crate::sync::{local_is_newer, merge, reconcile_entity};
    let local = json!({"id": "e1", "name": "FOX", "status": "merged", "merged_into": "e0", "aliases": [],
                       "removed_aliases": ["foxlogger"], "curated_at": "2026-11-30T08:00:00Z", "updated_at": "2026-11-30T08:00:00Z"});
    let remote = json!({"id": "e1", "name": "FOX", "status": "confirmed", "aliases": ["FoxLogger", "PROJECT/FOX"],
                        "mention_count": 9, "updated_at": "2026-11-30T10:00:00Z"});
    assert!(!local_is_newer(&local, &remote), "remote lebih baru menurut updated_at");
    let mut row = merge(&local, &remote);
    reconcile_entity(&local, &remote, &mut row);
    assert_eq!(row["status"], "merged");
    assert_eq!(row["merged_into"], "e0");
    assert_eq!(row["aliases"], json!(["PROJECT/FOX"]), "alias yang dihapus pengguna tidak hidup lagi");
    assert_eq!(row["removed_aliases"], json!(["foxlogger"]));
}

#[test]
fn retracted_kin_is_sticky_in_sync() {
    use crate::sync::{local_is_newer, merge, reconcile_kin};
    let local = json!({"id": "k1", "from": "a", "to": "a", "retracted": true, "updated_at": "2026-11-30T08:00:00Z"});
    let remote = json!({"id": "k1", "from": "a", "to": "a", "confidence": 0.9, "updated_at": "2026-11-30T09:00:00Z"});
    for (l, r) in [(&local, &remote), (&remote, &local)] {
        let mut row = if local_is_newer(l, r) { merge(r, l) } else { merge(l, r) };
        reconcile_kin(l, r, &mut row);
        assert_eq!(row["retracted"], json!(true), "tombstone menang di kedua arah");
    }
}

#[tokio::test]
async fn curated_rename_and_merge_survive_sync_with_a_stale_computer() {
    use crate::sync::{self, SyncSettings};
    use memory_core::model::{Entity, EntityKind, EntityStatus, Evidence, Fact, FactKind, FactStatus};
    use memory_extract::curate::{EditStatus, EntityEdit};

    let drive = tempfile::tempdir().unwrap();
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (a, b) = (rt(da.path()).await, rt(db.path()).await);
    for (r, name) in [(&a, "Laptop"), (&b, "PC")] {
        sync::save_settings(
            &r.vault,
            SyncSettings { dir: Some(drive.path().to_path_buf()), interval_minutes: 0, device_name: Some(name.into()), server: None },
        )
        .unwrap();
        sync::set_passphrase(&r.vault, Some("rahasia-keluarga")).unwrap();
        r.pipeline.ensure_subject("budi", Some("Budi")).await.unwrap();
    }
    let ent = |id: &str, name: &str, mentions: u32| Entity {
        id: id.into(),
        subject: "budi".into(),
        kind: EntityKind::Person,
        name: name.into(),
        status: EntityStatus::Confirmed,
        mention_count: mentions,
        created_at: "2026-01-01T00:00:00Z".into(),
        ..Default::default()
    };
    let fact = |id: &str, entity: &str| Fact {
        id: id.into(),
        subject: "budi".into(),
        entity_id: entity.into(),
        predicate: "hobi".into(),
        category: "umum".into(),
        object_entity: None,
        object_text: format!("hobi {id}"),
        kind: FactKind::Fact,
        exclusive: false,
        time: memory_core::TimeRef::Unknown,
        valid_from: None,
        valid_to: None,
        ongoing: true,
        time_confidence: 1.0,
        observed_at: "2026-01-01".into(),
        confidence: 0.8,
        evidence: vec![Evidence { episode_id: "ep".into(), quote: "q".into() }],
        status: FactStatus::Active,
        superseded_by: None,
        supersedes: None,
        created_at: "2026-01-01T00:00:00Z".into(),
        verified_at: None,
    };
    a.store.put_entity(&ent("x", "Pak Karno", 1), None).await.unwrap();
    a.store.put_entity(&ent("y", "Sukarno", 3), None).await.unwrap();
    sync::sync_now(&a).await.unwrap();
    sync::sync_now(&b).await.unwrap();
    assert!(b.store.get_entity("x").await.unwrap().is_some(), "B punya data awal A");

    // A: rename "Pak Karno" ke nama milik "Sukarno" -> satu ID (y), lalu rename y.
    let o = a
        .pipeline
        .update_entity("budi", "x", &EntityEdit { name: Some("Sukarno".into()), merge: true, ..Default::default() })
        .await
        .unwrap();
    assert_eq!(o.status, EditStatus::Merged);
    let o = a.pipeline.update_entity("budi", "y", &EntityEdit { name: Some("Sukarno Hadi".into()), ..Default::default() }).await.unwrap();
    assert_eq!(o.status, EditStatus::Updated);

    // B (belum sync): pipeline menulis fakta baru ke x dan menaikkan sebutan x dan y (updated_at lebih baru).
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    b.store.put_fact(&fact("f_b", "x")).await.unwrap();
    let mut bx = b.store.get_entity("x").await.unwrap().unwrap();
    bx.mention_count += 1;
    b.store.put_entity(&bx, None).await.unwrap();
    let mut by = b.store.get_entity("y").await.unwrap().unwrap();
    by.mention_count += 1;
    b.store.put_entity(&by, None).await.unwrap();

    sync::sync_now(&b).await.unwrap();
    let ra = sync::sync_now(&a).await.unwrap();
    sync::sync_now(&b).await.unwrap();
    assert!(ra.repointed >= 1, "fakta B yang menunjuk x dialihkan di A: {ra:?}");

    for (r, dev) in [(&a, "A"), (&b, "B")] {
        let x = r.store.get_entity("x").await.unwrap().unwrap();
        assert_eq!((x.status, x.merged_into.as_deref()), (EntityStatus::Merged, Some("y")), "{dev}: x tetap tergabung");
        let y = r.store.get_entity("y").await.unwrap().unwrap();
        assert_eq!(y.name, "Sukarno Hadi", "{dev}: rename A tidak tertimpa sebutan B");
        assert!(y.aliases.iter().any(|n| n == "Pak Karno"), "{dev}: {:?}", y.aliases);
        assert_eq!(r.store.get_fact("f_b").await.unwrap().unwrap().entity_id, "y", "{dev}: fakta B pindah ke y");
        let names: Vec<String> = r.store.list_entities("budi", None, 100, 0).await.unwrap().into_iter().map(|e| e.name).collect();
        assert!(!names.iter().any(|n| n == "Pak Karno"), "{dev}: entitas tergabung tidak tampil: {names:?}");
        assert_eq!(
            r.store.entities_by_alias("budi", "pak karno").await.unwrap().iter().map(|e| e.id.as_str()).collect::<Vec<_>>(),
            vec!["y"]
        );
    }
}

/// Regresi "vault 38 GB": snapshot server/perangkat lain yang masih merujuk entitas yang di
/// sini sudah `merged` tidak boleh membuat episode ditulis ulang di setiap sync. Dulu union
/// daftar `entity_ids` menyisipkan kembali ID lama, `finish_import` membuangnya lagi
/// (satu tulisan per entitas), dan siklus itu berulang tiap 10 menit.
#[tokio::test]
async fn stale_merged_refs_in_pulled_snapshot_do_not_rewrite_episodes() {
    use crate::sync::{self, SyncReport, SyncState};
    use memory_core::model::{Entity, EntityKind, EntityStatus};

    let dir = tempfile::tempdir().unwrap();
    let a = rt(dir.path()).await;
    a.pipeline.ensure_subject("budi", Some("Budi")).await.unwrap();
    let ent = |id: &str, status: EntityStatus, into: Option<&str>| Entity {
        id: id.into(),
        subject: "budi".into(),
        kind: EntityKind::Person,
        name: format!("Nama {id}"),
        status,
        merged_into: into.map(Into::into),
        created_at: "2026-01-01T00:00:00Z".into(),
        ..Default::default()
    };
    a.store.put_entity(&ent("y", EntityStatus::Confirmed, None), None).await.unwrap();
    a.store.put_entity(&ent("z", EntityStatus::Confirmed, None), None).await.unwrap();
    a.store.put_entity(&ent("x", EntityStatus::Merged, Some("y")), None).await.unwrap();
    // Lokal sudah bersih (x → y), lebih baru dari salinan di server.
    let local = json!({"id": "e1", "subject": "budi", "text": "cerita panjang", "status": "active",
                       "entity_ids": ["y", "z"], "updated_at": "2026-02-01T00:00:00Z"});
    a.store.upsert("episode", "e1", &local, None).await.unwrap();
    // Server: masih menyimpan x (hub menggabungkan daftar secara union, tak pernah membuang).
    let stale = json!({"id": "e1", "subject": "budi", "text": "cerita panjang", "status": "active",
                       "entity_ids": ["x", "z", "y"], "updated_at": "2026-01-15T00:00:00Z"});
    let snapshot = format!("{}\n", json!({"t": "episode", "r": stale}));

    let mut st = SyncState::default();
    for round in 0..3 {
        let mut rep = SyncReport::default();
        sync::apply_lines(&a, snapshot.as_bytes(), &mut st, &mut rep).await.unwrap();
        sync::finish_import(&a, &mut st, &mut rep).await;
        assert_eq!(rep.updated, 0, "putaran {round}: episode tidak ditulis ulang: {rep:?}");
        let e1: serde_json::Value = a.store.require("episode", "e1").await.unwrap();
        assert_eq!(e1["updated_at"], "2026-02-01T00:00:00Z", "putaran {round}: tidak ada tulisan dari repoint");
        let ids: Vec<&str> = e1["entity_ids"].as_array().unwrap().iter().filter_map(|v| v.as_str()).collect();
        assert!(!ids.contains(&"x"), "putaran {round}: rujukan lama tidak kembali: {ids:?}");
    }
}

#[test]
fn prune_exports_keeps_newest_stamped_folders_only() {
    let d = tempfile::tempdir().unwrap();
    for n in ["20261101T000000Z", "20261102T000000Z", "20261103T000000Z", "restore-20261001T000000Z", "pilihan-pengguna", "2026-bukan-cap"]
    {
        std::fs::create_dir_all(d.path().join(n).join("tables")).unwrap();
    }
    std::fs::write(d.path().join(".sync-snapshot.gz"), b"x").unwrap();
    assert_eq!(crate::archive::prune_exports(d.path(), 2).unwrap(), 2);
    let mut left: Vec<String> =
        std::fs::read_dir(d.path()).unwrap().flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect();
    left.sort();
    assert_eq!(left, vec![".sync-snapshot.gz", "2026-bukan-cap", "20261102T000000Z", "20261103T000000Z", "pilihan-pengguna"]);
    assert_eq!(crate::archive::prune_exports(d.path(), 0).unwrap(), 0, "0 = simpan semua");
}

/// `vault rebuild`: salinan lengkap (termasuk embedding) dipasang saat vault dibuka lagi.
#[tokio::test]
async fn vault_rebuild_copies_everything_and_swaps_on_next_open() {
    let dir = tempfile::tempdir().unwrap();
    // SurrealKV melepas kuncinya di latar setelah handle terakhir di-drop; di dunia nyata
    // `engram vault rebuild` adalah proses terpisah yang sudah keluar.
    let open = || async {
        let mut cfg = MemoryConfig::for_tests(DIM);
        cfg.vault.path = dir.path().to_path_buf();
        cfg.vault.engine = "surrealkv".into();
        for _ in 0..100 {
            match Runtime::open_with(cfg.clone(), Arc::new(ScriptedLlm::new(llm)), Arc::new(HashEmbedder::new(DIM))).await {
                Ok(r) => return r,
                Err(e) if e.to_string().contains("already locked") => tokio::time::sleep(std::time::Duration::from_millis(100)).await,
                Err(e) => panic!("{e}"),
            }
        }
        panic!("kunci database tidak pernah dilepas");
    };
    {
        let a = open().await;
        a.pipeline.ensure_subject("budi", Some("Budi")).await.unwrap();
        let emb: Vec<f32> = (0..DIM).map(|i| i as f32 / 100.0).collect();
        a.store
            .upsert("episode", "e1", &json!({"id": "e1", "subject": "budi", "text": "cerita", "status": "active"}), Some(&emb))
            .await
            .unwrap();
        let rep = crate::storage::rebuild_db(&a).await.unwrap();
        assert_eq!(rep.rows["episode"], 1);
        assert_eq!(rep.rows["subject"], 1);
        assert!(dir.path().join(crate::storage::REBUILD_DIR).join(crate::storage::REBUILD_MARKER).is_file());
    }
    // Dibuka ulang: Runtime memasang database baru sebelum membukanya.
    let b = open().await;
    assert!(!dir.path().join(crate::storage::REBUILD_DIR).exists(), "salinan sudah dipasang");
    let olds: Vec<String> = std::fs::read_dir(dir.path())
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| n.starts_with("db-skv.pre-rebuild-"))
        .collect();
    assert_eq!(olds.len(), 1, "database lama disimpan: {olds:?}");
    assert!(!dir.path().join("db-skv").join(crate::storage::REBUILD_MARKER).exists());
    let e: serde_json::Value = b.store.require("episode", "e1").await.unwrap();
    assert_eq!(e["text"], "cerita");
    assert_eq!(b.store.embedding_of("episode", "e1").await.unwrap().map(|v| v.len()), Some(DIM));
    assert!(b.store.get_subject("budi").await.unwrap().is_some());
    assert!(crate::storage::apply_pending_rebuild(dir.path()).unwrap().is_none(), "idempoten");
}
