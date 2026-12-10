//! Umpan balik agent atas butir memori yang baru saja ia terima.
//!
//! Agent paling tahu saat memori yang disajikan keliru atau usang: ia baru saja
//! membandingkannya dengan kode/keadaan nyata. Sebelumnya koreksi hanya lewat alur
//! `compact` (dua langkah, untuk fakta saja) atau `curate_lesson`. `feedback` adalah satu
//! panggilan ringan untuk semua jenis butir. Tidak ada yang dihapus: fakta salah ditolak
//! (status `rejected`), fakta usang ditutup (`valid_to`), pelajaran diarsipkan dengan
//! alasan, episode salah dikarantina; semuanya bisa dibalik lewat kurasi.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use memory_core::ids::now_rfc3339;
use memory_core::model::*;

use crate::{ExtractError, Pipeline, Result};

/// Penilaian agent atas satu butir memori.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// Tepat dan membantu: perkuat (keyakinan/kepentingan naik sedikit).
    Useful,
    /// Keliru sejak awal: tolak/arsipkan/karantina.
    Wrong,
    /// Dulu benar, kini tidak berlaku lagi: tutup sebagai riwayat.
    Stale,
}

impl Verdict {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "useful" | "berguna" | "benar" | "correct" => Some(Self::Useful),
            "wrong" | "salah" | "incorrect" => Some(Self::Wrong),
            "stale" | "usang" | "outdated" | "obsolete" => Some(Self::Stale),
            _ => None,
        }
    }
}

/// Hasil umpan balik: butir apa yang berubah dan menjadi apa.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct FeedbackOutcome {
    /// `fact` | `lesson` | `principle` | `episode`.
    pub kind: String,
    pub id: String,
    pub verdict: Verdict,
    /// Keadaan baru dalam kalimat pendek.
    pub result: String,
}

/// Kenaikan keyakinan untuk penilaian `useful`.
const USEFUL_BOOST: f32 = 0.05;
/// Penurunan kepentingan episode yang dinilai usang.
const STALE_EPISODE_PENALTY: f32 = 0.2;

fn today() -> String {
    memory_core::time::today_iso()
}

fn yesterday() -> String {
    (memory_core::time::today() - chrono::Duration::days(1)).format("%Y-%m-%d").to_string()
}

/// Pisahkan awalan jenis (`f:`, `ls:`, `ep:`, `pr:`) dari ID.
fn split_id(raw: &str) -> (Option<&'static str>, String) {
    let raw = raw.trim();
    for (prefix, kind) in [("f:", "fact"), ("ls:", "lesson"), ("ep:", "episode"), ("pr:", "principle"), ("principle:", "principle")] {
        if let Some(rest) = raw.strip_prefix(prefix) {
            return (Some(kind), rest.trim().to_string());
        }
    }
    (None, raw.to_string())
}

impl Pipeline {
    /// Terapkan umpan balik `verdict` pada butir `raw_id` (boleh berawalan `f:`/`ls:`/`ep:`;
    /// tanpa awalan dicari di fakta, pelajaran, prinsip, lalu episode).
    pub async fn feedback(&self, subject: &str, raw_id: &str, verdict: Verdict, note: Option<&str>) -> Result<FeedbackOutcome> {
        let (hint, id) = split_id(raw_id);
        if id.is_empty() {
            return Err(ExtractError::Invalid("id wajib diisi".into()));
        }
        let note = note.map(str::trim).filter(|n| !n.is_empty());
        let lock = self.subject_lock(subject).await;
        let _g = lock.lock().await;
        let out = |kind: &str, result: String| FeedbackOutcome { kind: kind.into(), id: id.clone(), verdict, result };

        if matches!(hint, None | Some("fact"))
            && let Some(f) = self.store.get_fact(&id).await?
        {
            if f.subject != subject {
                return Err(ExtractError::Invalid(format!("fakta {id} bukan milik subjek {subject}")));
            }
            let result = match verdict {
                Verdict::Useful => {
                    let c = (f.confidence + USEFUL_BOOST).min(0.99);
                    let day = memory_core::time::today_iso();
                    self.store.patch("fact", &id, json!({"confidence": c, "verified_at": day})).await?;
                    format!("keyakinan {:.2} → {c:.2}, dicek {day}", f.confidence)
                }
                Verdict::Wrong => {
                    self.store.patch("fact", &id, json!({"status": "rejected", "ongoing": false})).await?;
                    "ditolak (tidak lagi tampil)".into()
                }
                Verdict::Stale => {
                    if f.valid_to.is_some() {
                        format!("sudah ditutup ({})", f.valid_to.as_deref().unwrap_or("?"))
                    } else {
                        // `valid_to` inklusif: kemarin, agar hari ini sudah tidak "berlaku".
                        let end = yesterday().max(f.valid_from.clone().unwrap_or_default());
                        self.store.patch("fact", &id, json!({"valid_to": end, "ongoing": false})).await?;
                        format!("ditutup per {end} (kini riwayat)")
                    }
                }
            };
            return Ok(out("fact", result));
        }

        if matches!(hint, None | Some("lesson"))
            && let Some(mut l) = self.store.get_lesson(&id).await?
        {
            if l.subject != subject {
                return Err(ExtractError::Invalid(format!("pelajaran {id} bukan milik subjek {subject}")));
            }
            let result = match verdict {
                Verdict::Useful => {
                    l.occurrences = l.occurrences.saturating_add(1);
                    format!("dikonfirmasi (x{})", l.occurrences)
                }
                Verdict::Wrong | Verdict::Stale => {
                    // Awalan `salah:` mencegah ekstraksi/impor menghidupkannya kembali.
                    let tag = if verdict == Verdict::Wrong { "salah" } else { "usang" };
                    l.status = "archived".into();
                    l.archived_reason = Some(format!("{tag}: {}", note.unwrap_or("dinilai agent")));
                    l.curated_at = Some(now_rfc3339());
                    format!("diarsipkan ({tag})")
                }
            };
            self.store.put_lesson(&l).await?;
            return Ok(out("lesson", result));
        }

        if matches!(hint, None | Some("principle"))
            && let Some(mut p) = self.store.get::<Principle>("principle", &id).await?
        {
            if p.subject != subject {
                return Err(ExtractError::Invalid(format!("prinsip {id} bukan milik subjek {subject}")));
            }
            let result = match verdict {
                Verdict::Useful => {
                    p.confidence = (p.confidence + USEFUL_BOOST).min(0.99);
                    format!("keyakinan → {:.2}", p.confidence)
                }
                Verdict::Wrong => {
                    p.status = ReflectiveStatus::Rejected;
                    "ditolak".into()
                }
                Verdict::Stale => {
                    p.valid_to = Some(today());
                    p.status = ReflectiveStatus::Rejected;
                    "tidak berlaku lagi".into()
                }
            };
            self.store.put_principle(&p).await?;
            return Ok(out("principle", result));
        }

        if matches!(hint, None | Some("episode"))
            && let Some(e) = self.store.get_episode(&id).await?
        {
            if e.subject != subject {
                return Err(ExtractError::Invalid(format!("episode {id} bukan milik subjek {subject}")));
            }
            let result = match verdict {
                Verdict::Useful => {
                    let i = (e.importance + USEFUL_BOOST).min(1.0);
                    self.store.patch("episode", &id, json!({"importance": i})).await?;
                    format!("kepentingan → {i:.2}")
                }
                Verdict::Stale => {
                    let i = (e.importance - STALE_EPISODE_PENALTY).max(0.0);
                    self.store.patch("episode", &id, json!({"importance": i})).await?;
                    format!("kepentingan turun → {i:.2} (episode tetap sebagai riwayat)")
                }
                Verdict::Wrong => {
                    self.store.patch("episode", &id, json!({"status": "quarantined"})).await?;
                    "dikarantina (tidak tampil di recall)".into()
                }
            };
            return Ok(out("episode", result));
        }

        Err(ExtractError::Invalid(format!("butir {raw_id} tidak ditemukan (pakai ID dari project_context/recall: f:…, ls:…, ep:…)")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verdict_and_id_parsing() {
        assert_eq!(Verdict::parse("Usang"), Some(Verdict::Stale));
        assert_eq!(Verdict::parse("wrong"), Some(Verdict::Wrong));
        assert_eq!(Verdict::parse("?"), None);
        assert_eq!(split_id("f:abc"), (Some("fact"), "abc".into()));
        assert_eq!(split_id(" ls:x1 "), (Some("lesson"), "x1".into()));
        assert_eq!(split_id("plain"), (None, "plain".into()));
    }
}
