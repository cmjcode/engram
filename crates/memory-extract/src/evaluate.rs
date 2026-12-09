//! Gerbang review pelajaran proyek: pelajaran baru dari sesi agent lahir sebagai
//! `candidate`, dinilai terhadap event sesi sumbernya, lalu disetujui otomatis, ditolak
//! otomatis, atau masuk antrean review manusia (`[lessons] review_gate`).
//!
//! Penilaian memakai `llm.light_model` yang sudah dikonfigurasi; tidak ada tujuan jaringan
//! baru. Yang dikirim hanya proyeksi sesi yang dibatasi dan diredaksi (paling banyak
//! `eval_max_events` event, tiap teks `eval_field_chars` karakter).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use memory_core::config::LessonsConfig;
use memory_core::ids::now_rfc3339;
use memory_core::model::{Episode, Lesson, LessonEval, ReviewItem, ReviewKind, ReviewStatus};
use memory_core::privacy;
use memory_core::text::truncate_chars;
use memory_core::trace::{EventFilter, EventKind};
use memory_llm::{ModelRole, complete_json};

use crate::llm_types::LessonEvalOut;
use crate::{ExtractError, Pipeline, Result, det_id, prompts};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GateDecision {
    /// Langsung `active`.
    Accept,
    /// Langsung `rejected`.
    Reject,
    /// Masuk antrean review manusia.
    Review,
}

/// Keputusan gerbang dari skor evaluator. Skor di bawah `min_score` ditolak; skor tinggi
/// disetujui otomatis HANYA bila tugas di sesi sumber berhasil (`task_success` adalah
/// prasyarat, bukan satu suara); sisanya ke manusia. Sesi yang gagal tetap bisa memuat
/// jebakan yang benar, jadi kegagalan tugas tidak menolak otomatis.
pub fn gate_decision(cfg: &LessonsConfig, ev: &LessonEval) -> GateDecision {
    if ev.score < cfg.min_score {
        GateDecision::Reject
    } else if ev.score >= cfg.auto_accept_score && ev.task_success >= cfg.min_task_success {
        GateDecision::Accept
    } else {
        GateDecision::Review
    }
}

/// ID item review untuk satu kandidat pelajaran (deterministik: satu kandidat, satu item).
pub fn lesson_review_id(lesson_id: &str) -> String {
    det_id(&["lesson_candidate", lesson_id])
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct EvalItem {
    pub lesson_id: String,
    pub title: String,
    #[serde(default)]
    pub project: Option<String>,
    #[serde(default)]
    pub session_id: Option<String>,
    /// Jumlah event sesi di proyeksi (0 = dinilai dari ringkasan episode bukti).
    pub events: usize,
    /// Perkiraan token masukan (karakter / 4).
    pub est_tokens: usize,
    #[serde(default)]
    pub eval: Option<LessonEval>,
    #[serde(default)]
    pub decision: Option<GateDecision>,
    /// Status pelajaran setelah langkah ini.
    pub status: String,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct EvalReport {
    pub dry_run: bool,
    pub items: Vec<EvalItem>,
    pub accepted: u32,
    pub rejected: u32,
    pub review: u32,
    pub failed: u32,
    pub est_tokens: usize,
}

impl Pipeline {
    /// Teks yang dikirim ke evaluator untuk satu pelajaran, beserta jumlah event sesinya.
    pub async fn lesson_projection(&self, l: &Lesson) -> Result<(String, usize)> {
        let lc = &self.cfg.lessons;
        let field = lc.eval_field_chars.max(80);
        let mut doc = format!("PELAJARAN\nJenis: {}\nJudul: {}\nIsi: {}\n", l.kind.as_str(), l.title, truncate_chars(&l.detail, field));
        if !l.applicability.trim().is_empty() {
            doc.push_str(&format!("Berlaku: {}\n", truncate_chars(&l.applicability, 400)));
        }
        for ev in l.evidence.iter().filter(|e| !e.quote.trim().is_empty()).take(3) {
            doc.push_str(&format!("Kutipan bukti: {}\n", truncate_chars(&ev.quote, 400)));
        }
        let mut events = 0;
        if let Some(sid) = l.source_session.as_deref() {
            let session = self.store.get_session(sid).await?;
            let filter = EventFilter {
                kinds: vec![
                    EventKind::Prompt,
                    EventKind::Assistant,
                    EventKind::Command,
                    EventKind::ToolCall,
                    EventKind::FileEdit,
                    EventKind::Mcp,
                    EventKind::Error,
                ],
                limit: lc.eval_max_events.max(1),
                text_max: field,
                ..Default::default()
            };
            let evs = self.session_events(sid, session.as_ref(), &filter);
            events = evs.len();
            if !evs.is_empty() {
                doc.push_str(&format!("\nEVENT SESI ({events} terakhir, urut waktu):\n"));
                for e in &evs {
                    let mark = match (e.is_failure(), e.exit_code) {
                        (true, Some(c)) => format!(" GAGAL exit={c}"),
                        (true, None) => " GAGAL".to_string(),
                        _ => String::new(),
                    };
                    let tool = e.tool.as_deref().map(|t| format!(" {}", t.rsplit("__").next().unwrap_or(t))).unwrap_or_default();
                    if e.kind.is_tool() {
                        doc.push_str(&format!("#{} [{}{tool}{mark}] {}\n", e.prompt_number, e.kind.as_str(), e.summary));
                        if let Some(t) = e.text.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
                            doc.push_str(&format!("    -> {}\n", t.replace('\n', "\n       ")));
                        }
                    } else {
                        doc.push_str(&format!(
                            "#{} [{}{mark}] {}\n",
                            e.prompt_number,
                            e.kind.as_str(),
                            e.text.as_deref().unwrap_or(&e.summary).trim()
                        ));
                    }
                }
            }
        }
        if events == 0 {
            // Tanpa spool sesi (sesi lama, vault dipindah): nilai dari ringkasan episode bukti.
            let mut any = false;
            for ev in l.evidence.iter().take(3) {
                if let Some(ep) = self.store.get::<Episode>("episode", &ev.episode_id).await? {
                    if !any {
                        doc.push_str("\nEPISODE BUKTI:\n");
                        any = true;
                    }
                    doc.push_str(&format!("- {}: {}\n", ep.title, truncate_chars(&ep.summary, field)));
                }
            }
        }
        let (doc, _) = privacy::redact(&doc, &self.cfg.privacy);
        Ok((doc, events))
    }

    /// Buka item review untuk kandidat (bila belum ada yang terbuka).
    pub(crate) async fn open_lesson_review(&self, l: &Lesson) -> Result<()> {
        let id = lesson_review_id(&l.id);
        if let Some(r) = self.store.get_review(&id).await?
            && r.status == ReviewStatus::Open
        {
            return Ok(());
        }
        let score = l.eval.as_ref().map(|e| format!(", skor {:.2}", e.score)).unwrap_or_default();
        let r = ReviewItem {
            id,
            subject: l.subject.clone(),
            kind: ReviewKind::LessonCandidate,
            summary: format!(
                "Kandidat pelajaran ({}{score}) di {}: {}",
                l.kind.label_id(),
                l.project.as_deref().unwrap_or("tanpa proyek"),
                l.title
            ),
            targets: vec![l.id.clone()],
            payload: json!({"lesson": l.id, "project": l.project, "session": l.source_session, "eval": l.eval}),
            status: ReviewStatus::Open,
            note: None,
            created_at: now_rfc3339(),
            resolved_at: None,
        };
        self.store.put_review(&r).await?;
        Ok(())
    }

    /// Nilai satu kandidat dan terapkan keputusan gerbang. `dry_run` hanya menyusun proyeksi
    /// (tanpa memanggil LLM, tanpa menulis). Pelajaran yang bukan `candidate` tidak diubah.
    pub async fn evaluate_lesson(&self, subject: &str, id: &str, dry_run: bool) -> Result<EvalItem> {
        let id = id.trim().trim_start_matches("ls:");
        let l = self.store.get_lesson(id).await?.ok_or_else(|| ExtractError::Invalid(format!("pelajaran {id} tidak ada")))?;
        if l.subject != subject {
            return Err(ExtractError::Invalid(format!("pelajaran {id} bukan milik subjek {subject}")));
        }
        let (doc, events) = self.lesson_projection(&l).await?;
        let mut item = EvalItem {
            lesson_id: l.id.clone(),
            title: l.title.clone(),
            project: l.project.clone(),
            session_id: l.source_session.clone(),
            events,
            est_tokens: (doc.chars().count() + prompts::LESSON_EVAL_SYSTEM.chars().count()) / 4,
            eval: l.eval.clone(),
            decision: None,
            status: l.status.clone(),
            error: None,
        };
        if dry_run || l.status != "candidate" {
            return Ok(item);
        }
        // Panggilan LLM di luar kunci subjek; hasilnya diterapkan di dalam kunci.
        let out = complete_json::<LessonEvalOut>(
            self.llm.as_ref(),
            ModelRole::Light,
            "lesson_eval",
            prompts::LESSON_EVAL_SYSTEM,
            &doc,
            self.cfg.llm.max_retries,
        )
        .await;
        let lock = self.subject_lock(subject).await;
        let _g = lock.lock().await;
        let Some(mut cur) = self.store.get_lesson(id).await? else { return Ok(item) };
        if cur.status != "candidate" {
            item.status = cur.status;
            return Ok(item);
        }
        let now = now_rfc3339();
        match out {
            Ok(o) => {
                let c = |v: f32| if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 };
                let (task_success, reusable, grounded) = (c(o.task_success), c(o.reusable), c(o.grounded));
                let ev = LessonEval {
                    task_success,
                    reusable,
                    grounded,
                    score: (task_success + reusable + grounded) / 3.0,
                    model: self.cfg.llm.light_model.clone(),
                    at: now.clone(),
                };
                let decision = gate_decision(&self.cfg.lessons, &ev);
                cur.eval = Some(ev.clone());
                cur.updated_at = now.clone();
                match decision {
                    GateDecision::Accept => {
                        cur.status = "active".into();
                        cur.reviewed_at = Some(now);
                        cur.review_note = Some(format!("disetujui otomatis (skor {:.2})", ev.score));
                    }
                    GateDecision::Reject => {
                        cur.status = "rejected".into();
                        cur.reviewed_at = Some(now);
                        cur.review_note =
                            Some(format!("ditolak otomatis (skor {:.2} di bawah {:.2})", ev.score, self.cfg.lessons.min_score));
                    }
                    GateDecision::Review => {}
                }
                self.store.put_lesson(&cur).await?;
                if decision == GateDecision::Review {
                    self.open_lesson_review(&cur).await?;
                }
                item.eval = Some(ev);
                item.decision = Some(decision);
                item.status = cur.status;
            }
            Err(e) => {
                // Evaluator gagal: jangan diam-diam membuang kandidat; serahkan ke manusia.
                tracing::warn!(lesson = %id, error = %e, "evaluasi pelajaran gagal; kandidat masuk antrean review");
                self.open_lesson_review(&cur).await?;
                item.decision = Some(GateDecision::Review);
                item.error = Some(e.to_string());
            }
        }
        Ok(item)
    }

    /// Nilai kandidat yang belum punya skor (terbaru dulu), opsional hanya dari satu sesi.
    pub async fn evaluate_candidates(&self, subject: &str, session: Option<&str>, limit: usize, dry_run: bool) -> Result<EvalReport> {
        let session = session.map(crate::session::clean_session_id);
        let mut cands: Vec<Lesson> = self
            .store
            .list_lessons(subject, &[], Some("candidate"), 2000)
            .await?
            .into_iter()
            .filter(|l| session.as_deref().is_none_or(|s| l.source_session.as_deref() == Some(s)))
            .filter(|l| dry_run || l.eval.is_none() || session.is_some())
            .collect();
        cands.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        cands.truncate(limit.clamp(1, 200));
        let mut rep = EvalReport { dry_run, ..Default::default() };
        for l in cands {
            let item = match self.evaluate_lesson(subject, &l.id, dry_run).await {
                Ok(i) => i,
                Err(e) => EvalItem {
                    lesson_id: l.id.clone(),
                    title: l.title.clone(),
                    status: l.status.clone(),
                    error: Some(e.to_string()),
                    ..Default::default()
                },
            };
            rep.est_tokens += item.est_tokens;
            match (item.decision, item.error.is_some()) {
                (_, true) => rep.failed += 1,
                (Some(GateDecision::Accept), _) => rep.accepted += 1,
                (Some(GateDecision::Reject), _) => rep.rejected += 1,
                (Some(GateDecision::Review), _) => rep.review += 1,
                (None, _) => {}
            }
            rep.items.push(item);
        }
        Ok(rep)
    }

    /// Jalankan gerbang untuk pelajaran yang baru lahir sebagai kandidat. Dipanggil pipeline
    /// SETELAH kunci subjek dilepas. Galat per pelajaran tidak menggagalkan pemrosesan sumber.
    pub(crate) async fn gate_new_lessons(&self, subject: &str, ids: &[String]) {
        for id in ids {
            let res = match self.cfg.lessons.review_gate.trim() {
                "auto" => self.evaluate_lesson(subject, id, false).await.map(|_| ()),
                "always" => match self.store.get_lesson(id).await {
                    Ok(Some(l)) if l.status == "candidate" => self.open_lesson_review(&l).await,
                    Ok(_) => Ok(()),
                    Err(e) => Err(e.into()),
                },
                _ => Ok(()),
            };
            if let Err(e) = res {
                tracing::warn!(lesson = %id, error = %e, "gerbang review pelajaran gagal");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(task: f32, reusable: f32, grounded: f32) -> LessonEval {
        LessonEval {
            task_success: task,
            reusable,
            grounded,
            score: (task + reusable + grounded) / 3.0,
            model: String::new(),
            at: String::new(),
        }
    }

    #[test]
    fn gate_thresholds() {
        let cfg = LessonsConfig::default();
        assert_eq!(gate_decision(&cfg, &ev(0.9, 0.9, 0.9)), GateDecision::Accept);
        assert_eq!(gate_decision(&cfg, &ev(0.4, 0.4, 0.4)), GateDecision::Reject);
        assert_eq!(gate_decision(&cfg, &ev(0.7, 0.6, 0.65)), GateDecision::Review);
        // Tugas gagal: skor rata-rata tinggi pun tidak disetujui otomatis.
        assert_eq!(gate_decision(&cfg, &ev(0.3, 1.0, 1.0)), GateDecision::Review);
    }
}
