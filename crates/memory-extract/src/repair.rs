//! Perbaikan retroaktif data lama (`engram repair`): aturan baru yang hanya berlaku untuk episode
//! baru diterapkan ke isi vault yang sudah ada. Bawaan dry-run; hanya record yang benar-benar
//! berubah yang ditulis (value log SurrealKV pernah membengkak karena penulisan massal).
//!
//! 1. **Siklus hidup fakta**: versi lama ("dideploy ke v0.3.0") ditutup oleh versi lebih baru untuk
//!    entitas yang sama; fakta masalah/ketiadaan ("tidak ada tool ambil-per-ID") ditutup oleh fakta
//!    perbaikan yang lebih baru atau episode penyelesai yang lebih baru dengan topik sama.
//! 2. **Hitungan penceritaan ulang**: `retell_count` dihitung ulang dari episode yang benar-benar
//!    menceritakan ulang (bukan snapshot dokumen atau giliran sesi agent). Hanya pernah diturunkan.

use std::collections::{BTreeMap, HashMap};

use memory_core::model::{Episode, EpisodeStatus, Fact, FactCategory, FactKind, FactStatus, SourceKind};
use memory_store::repo::EpisodeFilter;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::reconcile::{is_problem_fact, is_resolving_episode, lifecycle_updates};
use crate::{Pipeline, Result};

/// Hasil `repair_memory`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct RepairReport {
    pub dry_run: bool,
    pub facts_scanned: usize,
    /// Fakta "berlaku" yang ditutup menjadi riwayat.
    pub facts_closed: usize,
    /// Fakta keadaan "satu hari" yang dibuka lagi menjadi "berlaku sejak hari itu".
    #[serde(default)]
    pub facts_reopened: usize,
    /// Contoh (maks. 30): `[id, pernyataan, alasan]`.
    pub fact_samples: Vec<[String; 3]>,
    pub episodes_scanned: usize,
    /// Episode yang `retell_count`-nya diturunkan.
    pub retell_fixed: usize,
    /// Contoh (maks. 20): `[id, judul, lama, baru]`.
    pub retell_samples: Vec<[String; 4]>,
}

/// Paling banyak episode penyelesai yang diperiksa per entitas.
const RESOLVER_EPISODES_PER_ENTITY: usize = 200;

fn fact_day(f: &Fact) -> String {
    f.valid_from.clone().filter(|d| d.len() >= 10).unwrap_or_else(|| f.observed_at.chars().take(10).collect())
}

fn episode_day(e: &Episode) -> String {
    if !e.observed_at.is_empty() { e.observed_at.chars().take(10).collect() } else { memory_core::time::local_day(&e.created_at) }
}

fn is_resolver_episode(e: &Episode) -> bool {
    is_resolving_episode(e.obs_type.as_deref(), &format!("{} {}", e.title, e.summary))
}

/// Episode penyelesai untuk [`backfill_lifecycle`].
#[derive(Debug, Clone, Default)]
pub struct ResolverEp {
    pub id: String,
    /// Tanggal kejadian (ISO).
    pub day: String,
    /// Waktu masuk vault (RFC 3339): pemecah seri bila fakta dan penyelesai bertanggal sama.
    pub created_at: String,
    /// Judul + ringkasan.
    pub text: String,
}

impl ResolverEp {
    fn of(e: &Episode) -> Self {
        Self { id: e.id.clone(), day: episode_day(e), created_at: e.created_at.clone(), text: format!("{} {}", e.title, e.summary) }
    }

    /// Fakta `f` terjadi sebelum penyelesai ini: hari lebih awal, atau hari sama tetapi fakta
    /// lebih dulu masuk vault dan tidak berasal dari episode penyelesai itu sendiri. Dulu hanya
    /// hari yang lebih awal yang dihitung, sehingga masalah dan implementasinya pada hari yang
    /// sama (rencana pagi, implementasi sore) tidak pernah tertutup.
    fn comes_after(&self, f: &Fact) -> bool {
        let fd = fact_day(f);
        fd < self.day
            || (fd == self.day
                && !f.created_at.is_empty()
                && f.created_at < self.created_at
                && !f.evidence.iter().any(|e| e.episode_id == self.id))
    }
}

/// Fakta berlaku yang ditutup oleh fakta lain atau episode penyelesai yang LEBIH BARU. Fungsi murni.
pub fn backfill_lifecycle(facts: &[Fact], resolvers: &[ResolverEp]) -> Vec<(Fact, &'static str)> {
    let mut closed: HashMap<String, (Fact, &'static str)> = HashMap::new();
    let mut by_day: Vec<&Fact> = facts.iter().filter(|f| f.status == FactStatus::Active).collect();
    by_day.sort_by_key(|f| fact_day(f));
    // 1. Fakta yang lebih baru (versi atau perbaikan) menutup fakta yang lebih lama.
    for newer in by_day.iter().filter(|f| f.is_current()) {
        if closed.contains_key(&newer.id) {
            continue;
        }
        let day = fact_day(newer);
        let older: Vec<Fact> =
            by_day.iter().filter(|o| o.id != newer.id && fact_day(o) <= day && !closed.contains_key(&o.id)).map(|o| (*o).clone()).collect();
        for c in lifecycle_updates(&older, std::slice::from_ref(*newer), None, &day) {
            closed.entry(c.id.clone()).or_insert((c, "fakta lebih baru"));
        }
    }
    // 2. Episode penyelesai yang lebih baru menutup masalah bertopik sama.
    for r in resolvers {
        let open: Vec<Fact> = by_day
            .iter()
            .filter(|o| o.is_current() && is_problem_fact(o) && !closed.contains_key(&o.id) && r.comes_after(o))
            .map(|o| (*o).clone())
            .collect();
        if open.is_empty() {
            continue;
        }
        for c in lifecycle_updates(&open, &[], Some(&r.text), &r.day) {
            closed.entry(c.id.clone()).or_insert((c, "episode penyelesai"));
        }
    }
    let mut out: Vec<(Fact, &'static str)> = closed.into_values().collect();
    out.sort_by(|a, b| a.0.id.cmp(&b.0.id));
    out
}

/// Fakta keadaan yang tersimpan sebagai "satu hari" padahal maksudnya "sejak hari itu" (fakta
/// tanpa waktu sendiri dari sesi agent dulu mewarisi tanggal titik episodenya). Dibuka lagi
/// hanya bila: pelakunya bukan subjek sendiri (tindakan subjek, "Pamungkas menambahkan X",
/// memang kejadian hari itu: di vault nyata ada 6.000+), aktif, jenis fakta (bukan
/// preferensi), bukan peristiwa, bukan masalah (masalah
/// yang ditutup penyelesai di hari yang sama juga berbentuk satu hari), tidak digantikan fakta
/// lain, dan mulai = akhir = tanggal pengamatan. Fungsi murni; hasilnya salinan yang dibuka.
pub fn reopen_point_state_facts(facts: &[Fact], self_id: Option<&str>) -> Vec<Fact> {
    facts
        .iter()
        .filter(|f| {
            let observed: String = f.observed_at.chars().take(10).collect();
            f.status == FactStatus::Active
                && f.kind == FactKind::Fact
                && f.category != FactCategory::Peristiwa.as_str()
                && f.superseded_by.is_none()
                && self_id != Some(f.entity_id.as_str())
                && f.valid_from.as_deref() == Some(observed.as_str())
                && f.valid_to.as_deref() == Some(observed.as_str())
                && !is_problem_fact(f)
        })
        .map(|f| {
            let mut c = f.clone();
            c.valid_to = None;
            c.ongoing = true;
            c
        })
        .collect()
}

/// `retell_count` yang benar untuk tiap episode yang dirujuk lewat `retelling_of`.
/// - Anggota rollup `compact` (status `Retelling`) selalu dihitung: 1 + hitungan anggota itu sendiri
///   (rollup bertingkat menjumlahkan anggotanya, sama seperti `rollup_episodes`).
/// - Penceritaan ulang biasa (status `Active`) hanya dihitung bila jenis sumbernya memang
///   penceritaan ulang (bukan snapshot dokumen atau giliran sesi agent); sumber tak dikenal tetap dihitung.
pub fn true_retell_counts(episodes: &[Episode], kinds: &HashMap<String, SourceKind>) -> HashMap<String, u32> {
    let mut referrers: HashMap<&str, Vec<&Episode>> = HashMap::new();
    for e in episodes {
        if let Some(t) = e.retelling_of.as_deref().filter(|t| *t != e.id) {
            referrers.entry(t).or_default().push(e);
        }
    }
    fn count<'a>(
        id: &'a str,
        referrers: &HashMap<&'a str, Vec<&'a Episode>>,
        kinds: &HashMap<String, SourceKind>,
        memo: &mut HashMap<String, u32>,
        visiting: &mut std::collections::HashSet<String>,
    ) -> u32 {
        if let Some(n) = memo.get(id) {
            return *n;
        }
        if !visiting.insert(id.to_string()) {
            return 0; // siklus retelling_of: jangan dihitung dua kali
        }
        let mut n = 0u32;
        for r in referrers.get(id).map(Vec::as_slice).unwrap_or_default() {
            if r.status == EpisodeStatus::Retelling {
                n = n.saturating_add(1 + count(&r.id, referrers, kinds, memo, visiting));
            } else if kinds.get(&r.source_id).is_none_or(|k| k.counts_as_retelling()) {
                n = n.saturating_add(1);
            }
        }
        visiting.remove(id);
        memo.insert(id.to_string(), n);
        n
    }
    let mut memo: HashMap<String, u32> = HashMap::new();
    let mut visiting = std::collections::HashSet::new();
    let ids: Vec<&str> = referrers.keys().copied().collect();
    for id in ids {
        count(id, &referrers, kinds, &mut memo, &mut visiting);
    }
    memo
}

impl Pipeline {
    /// Terapkan aturan siklus hidup fakta dan hitungan penceritaan ulang ke data lama.
    pub async fn repair_memory(&self, subject: &str, apply: bool) -> Result<RepairReport> {
        let lock = self.subject_lock(subject).await;
        let _g = lock.lock().await;
        let mut rep = RepairReport { dry_run: !apply, ..Default::default() };

        // --- 0. Fakta keadaan "satu hari" dibuka lagi, SEBELUM siklus hidup: versi yang dibuka
        //        masih bisa ditutup versi lebih baru di langkah 1.
        let mut facts = self.store.list_facts(subject, Some(FactStatus::Active), 1_000_000).await?;
        rep.facts_scanned = facts.len();
        let self_id = self.store.get_subject(subject).await?.and_then(|s| s.self_entity);
        let mut reopened: HashMap<String, Fact> =
            reopen_point_state_facts(&facts, self_id.as_deref()).into_iter().map(|f| (f.id.clone(), f)).collect();
        rep.facts_reopened = reopened.len();
        for f in facts.iter_mut() {
            if let Some(r) = reopened.get(&f.id) {
                *f = r.clone();
            }
        }

        // --- 1. Siklus hidup fakta, per entitas.
        let mut by_entity: BTreeMap<String, Vec<Fact>> = BTreeMap::new();
        for f in facts {
            by_entity.entry(f.entity_id.clone()).or_default().push(f);
        }
        let mut names: HashMap<String, String> = HashMap::new();
        for (entity_id, list) in &by_entity {
            let reopened_here: Vec<Fact> = list.iter().filter(|f| reopened.contains_key(&f.id)).cloned().collect();
            if !reopened_here.is_empty() {
                let name = match names.get(entity_id) {
                    Some(n) => n.clone(),
                    None => {
                        let n = self.store.get_entity(entity_id).await?.map(|e| e.name).unwrap_or_default();
                        names.insert(entity_id.clone(), n.clone());
                        n
                    }
                };
                for f in &reopened_here {
                    if rep.fact_samples.len() < 30 {
                        rep.fact_samples.push([f.id.clone(), f.statement(&name), "dibuka: keadaan sejak hari itu".into()]);
                    }
                }
            }
            let has_problem = list.iter().any(|f| f.is_current() && is_problem_fact(f));
            if list.len() < 2 && !has_problem {
                continue;
            }
            let resolvers: Vec<ResolverEp> = if has_problem {
                let mut eps = self.store.episodes_mentioning(entity_id, RESOLVER_EPISODES_PER_ENTITY).await?;
                eps.retain(|e| e.status == EpisodeStatus::Active && is_resolver_episode(e));
                let mut r: Vec<ResolverEp> = eps.iter().map(ResolverEp::of).collect();
                r.sort_by(|a, b| (&a.day, &a.created_at).cmp(&(&b.day, &b.created_at)));
                r
            } else {
                vec![]
            };
            let closed = backfill_lifecycle(list, &resolvers);
            if closed.is_empty() {
                continue;
            }
            let name = match names.get(entity_id) {
                Some(n) => n.clone(),
                None => {
                    let n = self.store.get_entity(entity_id).await?.map(|e| e.name).unwrap_or_default();
                    names.insert(entity_id.clone(), n.clone());
                    n
                }
            };
            for (f, why) in closed {
                rep.facts_closed += 1;
                if rep.fact_samples.len() < 30 {
                    rep.fact_samples.push([f.id.clone(), f.statement(&name), why.to_string()]);
                }
                // Ditutup lagi oleh siklus hidup: tulisan ini yang final.
                reopened.remove(&f.id);
                if apply {
                    self.store.put_fact(&f).await?;
                }
            }
        }
        if apply {
            for f in reopened.values() {
                self.store.put_fact(f).await?;
            }
        }

        // --- 2. Hitungan penceritaan ulang.
        let episodes = self.store.list_episodes(subject, &EpisodeFilter { limit: 10_000_000, ..Default::default() }).await?;
        rep.episodes_scanned = episodes.len();
        let sources = self.store.list_sources(subject, None, 10_000_000, 0).await?;
        let kinds: HashMap<String, SourceKind> = sources.into_iter().map(|s| (s.id, s.kind)).collect();
        let truth = true_retell_counts(&episodes, &kinds);
        for e in episodes.iter().filter(|e| e.retell_count > 0) {
            let want = truth.get(&e.id).copied().unwrap_or(0);
            if want >= e.retell_count {
                continue;
            }
            rep.retell_fixed += 1;
            if rep.retell_samples.len() < 20 {
                rep.retell_samples.push([e.id.clone(), e.title.clone(), e.retell_count.to_string(), want.to_string()]);
            }
            if apply {
                let mut tx = self.store.tx();
                tx.raw(
                    "UPDATE type::record('episode', $id) SET retell_count = $n RETURN NONE;",
                    memory_store::binds! {"id" => e.id, "n" => want},
                );
                tx.commit().await?;
            }
        }
        Ok(rep)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fact(id: &str, pred: &str, obj: &str, day: &str) -> Fact {
        serde_json::from_value(serde_json::json!({
            "id": id, "subject": "s", "entity_id": "engram", "predicate": pred, "category": "proyek",
            "object_text": obj, "valid_from": day, "observed_at": day, "confidence": 0.9, "status": "active"
        }))
        .unwrap()
    }

    #[test]
    fn older_version_closed_by_newer_only() {
        let facts = vec![fact("a", "dideploy ke", "versi v0.3.0", "2026-11-01"), fact("b", "merilis", "versi v0.9.1", "2026-12-09")];
        let out = backfill_lifecycle(&facts, &[]);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].0.id, "a");
        assert_eq!(out[0].0.valid_to.as_deref(), Some("2026-12-08"));
    }

    #[test]
    fn problem_closed_only_by_later_resolver_with_topic() {
        let facts = vec![fact("p", "tidak memiliki", "tool annotations readOnlyHint destructiveHint", "2026-12-01")];
        let early = vec![res("e", "2026-11-20", "2026-11-20T10:00:00Z", "Menambahkan tool annotations readOnlyHint")];
        assert!(backfill_lifecycle(&facts, &early).is_empty(), "penyelesai lebih lama tidak menutup");
        let other = vec![res("o", "2026-12-05", "2026-12-05T10:00:00Z", "Memperbaiki ukuran output recall")];
        assert!(backfill_lifecycle(&facts, &other).is_empty(), "topik lain tidak menutup");
        let fix = vec![res("f", "2026-12-05", "2026-12-05T10:00:00Z", "Menambahkan tool annotations readOnlyHint pada MCP")];
        let out = backfill_lifecycle(&facts, &fix);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].1, "episode penyelesai");
    }

    fn res(id: &str, day: &str, created_at: &str, text: &str) -> ResolverEp {
        ResolverEp { id: id.into(), day: day.into(), created_at: created_at.into(), text: text.into() }
    }

    #[test]
    fn same_day_implementation_closes_absence_fact() {
        // Kasus nyata ENGRAM 2026-11-30: pagi "belum punya jalur kurasi manual" (rencana), lalu
        // episode temuan "Implementasi Kurasi Manual Entitas" hari yang sama. Fakta ketiadaan
        // dulu tetap berlaku karena penyelesai harus bertanggal lebih baru dan jenisnya temuan.
        let mut absent = fact("k", "tidak memiliki", "jalur kurasi manual", "2026-11-30");
        absent.created_at = "2026-11-30T11:15:02Z".into();
        absent.evidence = vec![memory_core::model::Evidence { episode_id: "plan".into(), quote: String::new() }];
        let mut e: Episode = serde_json::from_value(serde_json::json!({
            "id": "impl", "subject": "s", "source_id": "x", "text": "", "obs_type": "discovery",
            "title": "Implementasi Kurasi Manual Entitas LLM-MEMORY (ENGRAM)",
            "summary": "mengimplementasikan modul curate.rs dengan endpoint API dan MCP tool",
            "observed_at": "2026-11-30", "created_at": "2026-12-09T09:01:21Z"
        }))
        .unwrap();
        assert!(is_resolver_episode(&e));
        let out = backfill_lifecycle(std::slice::from_ref(&absent), &[ResolverEp::of(&e)]);
        assert_eq!(out.len(), 1, "{out:?}");
        assert_eq!(out[0].0.valid_to.as_deref(), Some("2026-11-30"), "tidak boleh ditutup sebelum mulai");
        // Episode rencana sendiri (bertanggal sama, berisi "Rencana Perbaikan") bukan penyelesai.
        e.title = "Kendala Kurasi Manual dan Rencana Perbaikan LLM-MEMORY".into();
        e.summary = "belum memiliki jalur kurasi manual".into();
        assert!(!is_resolver_episode(&e));
        // Fakta yang berasal dari episode penyelesai itu sendiri tidak ditutup olehnya.
        let mut own = absent.clone();
        own.evidence = vec![memory_core::model::Evidence { episode_id: "impl2".into(), quote: String::new() }];
        let r = res("impl2", "2026-11-30", "2026-12-09T09:01:21Z", "Implementasi kurasi manual jalur baru");
        assert!(backfill_lifecycle(&[own], &[r]).is_empty());
    }

    #[test]
    fn point_state_facts_from_observed_day_are_reopened() {
        // Kasus nyata 2026-12-11: "ambang bawaan 0,45" (lainnya) dan "profil MCP coding" tersimpan
        // dengan valid_from = valid_to = hari sesi, sehingga menjadi riwayat keesokan harinya.
        let point = |id: &str, pred: &str, obj: &str, cat: &str| {
            let mut f = fact(id, pred, obj, "2026-12-11");
            f.category = cat.into();
            f.valid_to = Some("2026-12-11".into());
            f.observed_at = "2026-12-11".into();
            f
        };
        let state = point("s", "konfigurasi retrieval", "ambang kemiripan bawaan 0,45", "lainnya");
        let event = point("e", "merilis", "versi uji", "peristiwa");
        // Masalah yang ditutup episode penyelesai di hari yang sama juga berbentuk satu hari.
        let problem = point("p", "memiliki bug", "timeline mengabaikan limit", "bug");
        let mut replaced = point("r", "memakai", "Caddy", "infrastruktur");
        replaced.superseded_by = Some("nginx".into());
        let mut biography = point("b", "tinggal di", "Solo", "tempat_tinggal");
        biography.valid_from = Some("2005-01-01".into());
        biography.valid_to = Some("2005-01-01".into());
        let mut closed_later = point("c", "memakai", "RocksDB", "arsitektur");
        closed_later.valid_to = Some("2026-12-20".into());
        // Tindakan subjek sendiri (vault nyata: 6.000+ fakta "Pamungkas menambahkan X") tetap kejadian.
        let mut action = point("a", "menambahkan", "open_problems", "lainnya");
        action.entity_id = "self".into();

        let out = reopen_point_state_facts(&[state, event, problem, replaced, biography, closed_later, action], Some("self"));
        assert_eq!(out.iter().map(|f| f.id.as_str()).collect::<Vec<_>>(), vec!["s"]);
        assert_eq!((out[0].valid_to.as_deref(), out[0].ongoing), (None, true));
    }

    #[test]
    fn retell_counts_skip_documents_and_sessions() {
        let mk = |id: &str, src: &str, of: Option<&str>| {
            let mut e: Episode =
                serde_json::from_value(serde_json::json!({"id": id, "subject": "s", "source_id": src, "text": id})).unwrap();
            e.retelling_of = of.map(str::to_string);
            e
        };
        let eps = vec![mk("c", "s0", None), mk("r1", "doc", Some("c")), mk("r2", "chat", Some("c")), mk("r3", "sess", Some("c"))];
        let kinds: HashMap<String, SourceKind> = [
            ("doc".to_string(), SourceKind::Document),
            ("chat".to_string(), SourceKind::Chat),
            ("sess".to_string(), SourceKind::AgentSession),
        ]
        .into();
        assert_eq!(true_retell_counts(&eps, &kinds).get("c").copied(), Some(1));
    }

    #[test]
    fn rollup_members_count_recursively() {
        let mk = |id: &str, of: Option<&str>, st: EpisodeStatus| {
            let mut e: Episode =
                serde_json::from_value(serde_json::json!({"id": id, "subject": "s", "source_id": "sess", "text": id})).unwrap();
            e.retelling_of = of.map(str::to_string);
            e.status = st;
            e
        };
        // B = rollup dari A dan x; A = rollup dari y dan z. Semua sumber sesi agent.
        let eps = vec![
            mk("B", None, EpisodeStatus::Active),
            mk("A", Some("B"), EpisodeStatus::Retelling),
            mk("x", Some("B"), EpisodeStatus::Retelling),
            mk("y", Some("A"), EpisodeStatus::Retelling),
            mk("z", Some("A"), EpisodeStatus::Retelling),
            mk("s1", Some("B"), EpisodeStatus::Active),
        ];
        let kinds: HashMap<String, SourceKind> = [("sess".to_string(), SourceKind::AgentSession)].into();
        let t = true_retell_counts(&eps, &kinds);
        assert_eq!(t.get("A").copied(), Some(2));
        assert_eq!(t.get("B").copied(), Some(4), "A(1+2) + x(1); s1 sesi agent tidak dihitung");
    }
}
