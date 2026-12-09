//! Uji fitur sesi agent: gerbang review pelajaran, aktivitas sesi, ekspor, promosi skill.

use std::sync::Arc;

use memory_core::model::*;
use memory_core::trace::{EventFilter, EventKind, RetryOutcome, SESSION_EVENT_SCHEMA, TokenUsage};
use memory_llm::ChatRequest;
use memory_llm::mock::last_user;
use serde_json::{Value, json};

use crate::Pipeline;
use crate::activity::ActivityQuery;
use crate::curate::{LessonCreate, LessonEdit};
use crate::evaluate::{GateDecision, lesson_review_id};
use crate::review::Decision;
use crate::session::{SessionInit, ToolUseIn, TurnEnd};
use crate::testkit::pipeline_with;

/// LLM tiruan. `session`: satu pelajaran yang judulnya mengikuti kata kunci di prompt.
/// `lesson_eval`: skor mengikuti judul pelajaran (tinggi / rendah / tengah / gagal-tugas).
fn llm(req: &ChatRequest) -> memory_llm::Result<String> {
    let user = last_user(req);
    Ok(match req.task.as_str() {
        "session" => {
            let label =
                ["tinggi", "rendah", "tengah", "gagaltugas"].into_iter().find(|k| user.contains(&format!("kasus-{k}"))).unwrap_or("tengah");
            json!({
                "skip": false,
                "summary": {"request": "perbaiki tes", "investigated": "src/lib.rs", "learned": "tes butuh fitur", "completed": "tes lulus", "next_steps": ""},
                "observations": [{
                    "obs_type": "bugfix", "title": format!("Tes diperbaiki ({label})"),
                    "narrative": "Tes gagal karena fitur belum dinyalakan; dijalankan ulang dengan fitur.",
                    "concepts": [], "files_read": [], "files_modified": ["src/lib.rs"],
                    "entities": [{"name": "app", "kind": "project"}], "facts": [], "decisions": [],
                    "lessons": [{"kind": "pitfall", "title": format!("Jalankan tes dengan fitur {label}"), "detail": "Tanpa fitur itu tes gagal.", "applicability": "saat menjalankan cargo test", "quote": "jalankan tes"}],
                    "quotes": []
                }]
            })
            .to_string()
        }
        "lesson_eval" => {
            let (t, r, g) = if user.contains("fitur tinggi") {
                (0.9, 0.9, 0.9)
            } else if user.contains("fitur rendah") {
                (0.2, 0.3, 0.1)
            } else if user.contains("fitur gagaltugas") {
                (0.1, 1.0, 1.0)
            } else {
                (0.7, 0.7, 0.7)
            };
            json!({"task_success": t, "reusable": r, "grounded": g}).to_string()
        }
        _ => json!({"text": "ok"}).to_string(),
    })
}

async fn setup(gate: &str) -> (Pipeline, tempfile::TempDir) {
    let (mut p, dir) = pipeline_with(llm).await;
    let mut cfg = (*p.cfg).clone();
    cfg.lessons.review_gate = gate.into();
    p.cfg = Arc::new(cfg);
    p.ensure_subject("budi", Some("Budi")).await.unwrap();
    (p, dir)
}

fn tool(sid: &str, id: &str, name: &str, input: Value, response: Value, failed: bool) -> ToolUseIn {
    ToolUseIn {
        session_id: sid.into(),
        client: "claude-code".into(),
        project: Some("app".into()),
        cwd: None,
        tool_use_id: Some(id.into()),
        tool_name: name.into(),
        tool_input: input,
        tool_response: response,
        failed,
    }
}

/// Satu sesi: tes gagal, berkas disunting, tes yang sama lulus, satu panggilan MCP.
/// Mengembalikan episode yang lahir setelah giliran diproses.
async fn run_session(p: &Pipeline, sid: &str, prompt: &str) {
    p.session_init(
        "budi",
        SessionInit {
            session_id: sid.into(),
            client: "claude-code".into(),
            project: Some("app".into()),
            cwd: None,
            worktree: None,
            prompt: prompt.into(),
        },
    )
    .await
    .unwrap();
    p.record_tool_use(
        "budi",
        tool(
            sid,
            "t1",
            "Bash",
            json!({"command": "cargo test -p app"}),
            json!({"exit_code": 101, "stdout": "test parse ... FAILED"}),
            true,
        ),
    )
    .await
    .unwrap();
    p.record_tool_use(
        "budi",
        tool(sid, "t2", "Edit", json!({"file_path": "src/lib.rs", "old_string": "a", "new_string": "b"}), json!("ok"), false),
    )
    .await
    .unwrap();
    p.record_tool_use(
        "budi",
        tool(sid, "t3", "Bash", json!({"command": "cargo test -p app"}), json!({"stdout": "test result: ok"}), false),
    )
    .await
    .unwrap();
    p.record_tool_use("budi", tool(sid, "t4", "mcp__engram__recall", json!({"query": "tes"}), json!("tidak ada catatan"), false))
        .await
        .unwrap();
    let end = TurnEnd {
        session_id: sid.into(),
        client: "claude-code".into(),
        project: Some("app".into()),
        assistant_text: Some("Tes sekarang lulus setelah fitur dinyalakan dan src/lib.rs disunting.".into()),
        reason: "stop".into(),
        usage: Some(TokenUsage { model: "m".into(), input_tokens: 100, output_tokens: 20, cache_read_tokens: 300, cache_write_tokens: 5 }),
        ..Default::default()
    };
    let out = p.summarize_turn("budi", end).await.unwrap().expect("giliran dengan tool harus di-ingest");
    p.process_source(&out.source.id, out.job_id.as_deref()).await.unwrap();
}

async fn lesson_titled(p: &Pipeline, needle: &str) -> Lesson {
    let all = p.store.list_lessons("budi", &[], None, 100).await.unwrap();
    all.into_iter().find(|l| l.title.contains(needle)).unwrap_or_else(|| panic!("pelajaran '{needle}' tidak ada"))
}

#[tokio::test]
async fn auto_gate_accepts_rejects_and_queues_by_score() {
    let (p, _d) = setup("auto").await;
    run_session(&p, "s-tinggi", "kasus-tinggi: jalankan tes").await;
    run_session(&p, "s-rendah", "kasus-rendah: jalankan tes").await;
    run_session(&p, "s-tengah", "kasus-tengah: jalankan tes").await;
    run_session(&p, "s-gagal", "kasus-gagaltugas: jalankan tes").await;

    let hi = lesson_titled(&p, "fitur tinggi").await;
    assert_eq!(hi.status, "active");
    assert_eq!(hi.origin, "extracted");
    assert_eq!(hi.source_session.as_deref(), Some("s-tinggi"));
    assert_eq!(hi.applicability, "saat menjalankan cargo test");
    assert!(hi.eval.as_ref().is_some_and(|e| e.score > 0.85));
    assert!(hi.review_note.as_deref().unwrap_or("").contains("otomatis"));

    let lo = lesson_titled(&p, "fitur rendah").await;
    assert_eq!(lo.status, "rejected");
    assert!(lo.is_rejected());

    // Skor tengah: tetap kandidat, dengan item review terbuka.
    let mid = lesson_titled(&p, "fitur tengah").await;
    assert_eq!(mid.status, "candidate");
    let review = p.store.get_review(&lesson_review_id(&mid.id)).await.unwrap().expect("review kandidat");
    assert_eq!((review.kind, review.status), (ReviewKind::LessonCandidate, ReviewStatus::Open));

    // Skor rata-rata tinggi tetapi tugas gagal: tidak disetujui otomatis, ke manusia.
    let failed_task = lesson_titled(&p, "fitur gagaltugas").await;
    assert_eq!(failed_task.status, "candidate");

    // Hanya yang `active` yang sampai ke agent (konteks sesi dan hub memakai saringan ini).
    let active = p.store.list_lessons("budi", &[], Some("active"), 100).await.unwrap();
    assert_eq!(active.iter().map(|l| l.id.as_str()).collect::<Vec<_>>(), [hi.id.as_str()]);

    // Menyetujui lewat antrean review mengaktifkan pelajaran dan menutup item-nya.
    p.resolve_review(&review.id, Decision::Approve, None).await.unwrap();
    let mid = p.store.get_lesson(&mid.id).await.unwrap().unwrap();
    assert_eq!(mid.status, "active");
    assert!(mid.reviewed_at.is_some());
    assert_ne!(p.store.get_review(&review.id).await.unwrap().unwrap().status, ReviewStatus::Open);

    // Supersede: pengganti harus pelajaran aktif.
    let bad = LessonEdit { action: Some("supersede".into()), replacement: Some(failed_task.id.clone()), ..Default::default() };
    assert!(p.curate_lesson("budi", &mid.id, &bad).await.is_err(), "kandidat tidak boleh menjadi pengganti");
    let ok = LessonEdit { action: Some("supersede".into()), replacement: Some(hi.id.clone()), ..Default::default() };
    let sup = p.curate_lesson("budi", &mid.id, &ok).await.unwrap();
    assert_eq!((sup.status.as_str(), sup.superseded_by.as_deref()), ("superseded", Some(hi.id.as_str())));

    // Ekstraksi ulang sesi yang sama tidak menghidupkan pelajaran yang ditolak.
    run_session(&p, "s-rendah-2", "kasus-rendah: jalankan tes").await;
    assert_eq!(lesson_titled(&p, "fitur rendah").await.status, "rejected");
}

#[tokio::test]
async fn manual_gate_keeps_everything_for_review_and_off_activates() {
    let (p, _d) = setup("always").await;
    run_session(&p, "s1", "kasus-tinggi: jalankan tes").await;
    let l = lesson_titled(&p, "fitur tinggi").await;
    assert_eq!(l.status, "candidate");
    assert!(l.eval.is_none(), "mode manual tidak memanggil evaluator");
    assert!(p.store.get_review(&lesson_review_id(&l.id)).await.unwrap().is_some());

    // Evaluasi atas permintaan: dry-run tidak menulis; evaluasi nyata menerapkan gerbang.
    let dry = p.evaluate_candidates("budi", None, 10, true).await.unwrap();
    assert_eq!((dry.items.len(), dry.accepted), (1, 0));
    assert!(dry.est_tokens > 0);
    assert_eq!(p.store.get_lesson(&l.id).await.unwrap().unwrap().status, "candidate");
    let real = p.evaluate_candidates("budi", None, 10, false).await.unwrap();
    assert_eq!(real.accepted, 1);
    assert_eq!(real.items[0].decision, Some(GateDecision::Accept));
    assert_eq!(p.store.get_lesson(&l.id).await.unwrap().unwrap().status, "active");

    let (p, _d) = setup("off").await;
    run_session(&p, "s1", "kasus-rendah: jalankan tes").await;
    assert_eq!(lesson_titled(&p, "fitur rendah").await.status, "active", "gerbang mati = perilaku lama");
}

#[tokio::test]
async fn session_activity_summary_search_and_export() {
    let (p, _d) = setup("off").await;
    run_session(&p, "s1", "kasus-tinggi: jalankan tes").await;
    let s = p.require_session("budi", "s1").await.unwrap();
    assert_eq!((s.commands, s.failures), (2, 1));
    assert_eq!((s.input_tokens, s.output_tokens), (405, 20));
    assert!(p.require_session("orang-lain", "s1").await.is_err(), "sesi subjek lain tidak terlihat");

    let events = p.session_events("s1", Some(&s), &EventFilter::default());
    let kinds: Vec<EventKind> = events.iter().map(|e| e.kind).collect();
    assert_eq!(
        kinds,
        [
            EventKind::Prompt,
            EventKind::Command,
            EventKind::FileEdit,
            EventKind::Command,
            EventKind::Mcp,
            EventKind::Assistant,
            EventKind::Usage
        ]
    );
    assert!(events.iter().all(|e| e.summarized), "spool yang sudah dirangkum tetap terbaca");
    assert_eq!(events[1].exit_code, Some(101));
    assert_eq!(events[4].mcp_server.as_deref(), Some("engram"));

    let sum = p.session_summary("budi", "s1").await.unwrap();
    assert_eq!(sum.failures.len(), 1);
    assert_eq!(sum.failures[0].outcome, RetryOutcome::Succeeded);
    assert_eq!(sum.files_modified.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), ["src/lib.rs"]);
    assert_eq!((sum.mcp.len(), sum.mcp[0].calls), (1, 1));
    assert!(sum.usage_reported);
    assert_eq!(sum.usage.cache_read_tokens, 300);

    let failed = p.search_activity("budi", &ActivityQuery { failed_only: true, ..Default::default() }).await.unwrap();
    assert_eq!(failed.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), [events[1].id.as_str()]);
    let by_word = p
        .search_activity("budi", &ActivityQuery { query: Some("cargo test".into()), kinds: vec![EventKind::Command], ..Default::default() })
        .await
        .unwrap();
    assert_eq!(by_word.len(), 2);
    assert!(
        p.search_activity("budi", &ActivityQuery { project: Some("proyek-lain".into()), ..Default::default() }).await.unwrap().is_empty()
    );
    let one = p.events_by_ids("budi", &[events[1].id.clone()], 0).await.unwrap();
    assert_eq!(one.len(), 1);
    assert!(one[0].text.as_deref().unwrap_or("").contains("FAILED"));

    let filters = p.activity_filters("budi").await.unwrap();
    assert_eq!((filters.sessions, filters.clients.as_slice()), (1, ["claude-code".to_string()].as_slice()));

    let mut buf: Vec<u8> = Vec::new();
    let n = p.export_events("budi", &ActivityQuery::default(), &mut buf).await.unwrap();
    let lines: Vec<Value> = String::from_utf8(buf).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!((n, lines.len()), (events.len(), events.len()));
    assert!(lines.iter().all(|l| l["schema"] == SESSION_EVENT_SCHEMA && l["session_id"] == "s1"));
    assert_eq!(lines[1]["kind"], "command");
}

#[tokio::test]
async fn secrets_never_reach_evaluator_brief_or_lessons() {
    let (p, _d) = setup("always").await;
    let token = "ghp_abcdefghijklmnopqrstuvwxyz0123456789ABCD";
    p.session_init(
        "budi",
        SessionInit {
            session_id: "s1".into(),
            client: "claude-code".into(),
            project: Some("app".into()),
            cwd: None,
            worktree: None,
            prompt: "kasus-tinggi: jalankan tes".into(),
        },
    )
    .await
    .unwrap();
    p.record_tool_use(
        "budi",
        tool(
            "s1",
            "t1",
            "Bash",
            json!({"command": format!("curl -H 'Authorization: token {token}' https://example.invalid")}),
            json!({"exit_code": 22, "stdout": format!("ditolak untuk {token}")}),
            true,
        ),
    )
    .await
    .unwrap();

    let created = p
        .create_lesson(
            "budi",
            &LessonCreate {
                kind: "pitfall".into(),
                title: "Jangan panggil API tanpa izin".into(),
                detail: "Permintaan ditolak; minta izin dulu.".into(),
                applicability: Some("saat memanggil API".into()),
                session_id: Some("s1".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!((created.status.as_str(), created.origin.as_str(), created.project.as_deref()), ("candidate", "authored", Some("app")));
    assert!(p.store.get_review(&lesson_review_id(&created.id)).await.unwrap().is_some(), "kandidat tulisan agent tetap lewat review");

    let (projection, events) = p.lesson_projection(&created).await.unwrap();
    assert!(events >= 2);
    assert!(projection.contains("GAGAL exit=22"));
    assert!(!projection.contains(token), "token tidak boleh sampai ke evaluator");
    let (_, brief) = p.handoff_brief("budi", "s1").await.unwrap();
    assert!(brief.contains("kasus-tinggi") && !brief.contains(token));
    let mut buf: Vec<u8> = Vec::new();
    p.export_events("budi", &ActivityQuery::default(), &mut buf).await.unwrap();
    assert!(!String::from_utf8(buf).unwrap().contains(token));

    // Pelajaran yang memuat rahasia, bukti dari sesi lain, atau jenis tak dikenal ditolak.
    let with_secret = LessonCreate {
        kind: "pitfall".into(),
        title: "Pakai token".into(),
        detail: format!("gunakan {token}"),
        session_id: Some("s1".into()),
        ..Default::default()
    };
    assert!(p.create_lesson("budi", &with_secret).await.unwrap_err().to_string().contains("rahasia"));
    let foreign = LessonCreate {
        kind: "pitfall".into(),
        title: "Bukti salah".into(),
        detail: "x".into(),
        session_id: Some("s1".into()),
        evidence_events: vec!["ev:sesi-lain:1:0".into()],
        ..Default::default()
    };
    assert!(p.create_lesson("budi", &foreign).await.is_err());
    let bad_kind =
        LessonCreate { kind: "gosip".into(), title: "x".into(), detail: "y".into(), project: Some("app".into()), ..Default::default() };
    assert!(p.create_lesson("budi", &bad_kind).await.is_err());
}

#[tokio::test]
async fn promote_writes_skill_once_and_records_path() {
    let (p, _d) = setup("always").await;
    let l = p
        .create_lesson(
            "budi",
            &LessonCreate {
                kind: "workflow".into(),
                title: "Jalankan cargo check sebelum commit".into(),
                detail: "Cek kompilasi dulu.".into(),
                applicability: Some("sebelum git commit".into()),
                project: Some("app".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let repo = tempfile::tempdir().unwrap();
    // Kandidat belum boleh dijadikan skill.
    assert!(p.promote_lesson("budi", &l.id, repo.path(), false, false).await.unwrap_err().to_string().contains("aktif"));
    p.curate_lesson("budi", &l.id, &LessonEdit { action: Some("approve".into()), ..Default::default() }).await.unwrap();

    let draft = p.lesson_skill("budi", &l.id).await.unwrap();
    assert!(!repo.path().join(&draft.rel_path).exists(), "pratinjau tidak menulis berkas");
    let out = p.promote_lesson("budi", &l.id, repo.path(), false, true).await.unwrap();
    assert_eq!(out.written.len(), 2);
    let path = repo.path().join(".agents/skills/jalankan-cargo-check-sebelum-commit/SKILL.md");
    let body = std::fs::read_to_string(&path).unwrap();
    assert!(body.starts_with("---\nname: jalankan-cargo-check-sebelum-commit\n") && body.contains("Gunakan saat: sebelum git commit"));
    assert!(repo.path().join(".claude/skills/jalankan-cargo-check-sebelum-commit/SKILL.md").exists());
    assert_eq!(
        p.store.get_lesson(&l.id).await.unwrap().unwrap().skill_path.as_deref(),
        Some(".agents/skills/jalankan-cargo-check-sebelum-commit/SKILL.md")
    );

    // Tidak menimpa tanpa `force`.
    std::fs::write(&path, "suntingan tangan").unwrap();
    assert!(p.promote_lesson("budi", &l.id, repo.path(), false, false).await.is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "suntingan tangan");
    p.promote_lesson("budi", &l.id, repo.path(), true, false).await.unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), body);
}
