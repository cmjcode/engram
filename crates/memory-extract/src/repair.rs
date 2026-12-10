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

use memory_core::model::{Episode, EpisodeStatus, Fact, FactStatus, SourceKind};
use memory_store::repo::EpisodeFilter;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::reconcile::{RESOLVING_OBS_TYPES, is_problem_fact, lifecycle_updates, text_reports_resolution};
use crate::{Pipeline, Result};

/// Hasil `repair_memory`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct RepairReport {
    pub dry_run: bool,
    pub facts_scanned: usize,
    /// Fakta "berlaku" yang ditutup menjadi riwayat.
    pub facts_closed: usize,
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
    match e.obs_type.as_deref().map(|t| t.trim().to_lowercase()).filter(|t| !t.is_empty()) {
        Some(t) => RESOLVING_OBS_TYPES.contains(&t.as_str()),
        None => text_reports_resolution(&format!("{} {}", e.title, e.summary)),
    }
}

/// Fakta berlaku yang ditutup oleh fakta lain atau episode penyelesai yang LEBIH BARU
/// (`resolvers` = `(tanggal ISO, judul + ringkasan)`). Fungsi murni.
pub fn backfill_lifecycle(facts: &[Fact], resolvers: &[(String, String)]) -> Vec<(Fact, &'static str)> {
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
    for (day, text) in resolvers {
        let open: Vec<Fact> = by_day
            .iter()
            .filter(|o| o.is_current() && is_problem_fact(o) && !closed.contains_key(&o.id) && fact_day(o) < *day)
            .map(|o| (*o).clone())
            .collect();
        if open.is_empty() {
            continue;
        }
        for c in lifecycle_updates(&open, &[], Some(text), day) {
            closed.entry(c.id.clone()).or_insert((c, "episode penyelesai"));
        }
    }
    let mut out: Vec<(Fact, &'static str)> = closed.into_values().collect();
    out.sort_by(|a, b| a.0.id.cmp(&b.0.id));
    out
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

        // --- 1. Siklus hidup fakta, per entitas.
        let facts = self.store.list_facts(subject, Some(FactStatus::Active), 1_000_000).await?;
        rep.facts_scanned = facts.len();
        let mut by_entity: BTreeMap<String, Vec<Fact>> = BTreeMap::new();
        for f in facts {
            by_entity.entry(f.entity_id.clone()).or_default().push(f);
        }
        let mut names: HashMap<String, String> = HashMap::new();
        for (entity_id, list) in &by_entity {
            let has_problem = list.iter().any(|f| f.is_current() && is_problem_fact(f));
            if list.len() < 2 && !has_problem {
                continue;
            }
            let resolvers: Vec<(String, String)> = if has_problem {
                let mut eps = self.store.episodes_mentioning(entity_id, RESOLVER_EPISODES_PER_ENTITY).await?;
                eps.retain(|e| e.status == EpisodeStatus::Active && is_resolver_episode(e));
                let mut r: Vec<(String, String)> = eps.iter().map(|e| (episode_day(e), format!("{} {}", e.title, e.summary))).collect();
                r.sort();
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
                if apply {
                    self.store.put_fact(&f).await?;
                }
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
        let early = vec![("2026-11-20".to_string(), "Menambahkan tool annotations readOnlyHint".to_string())];
        assert!(backfill_lifecycle(&facts, &early).is_empty(), "penyelesai lebih lama tidak menutup");
        let other = vec![("2026-12-05".to_string(), "Memperbaiki ukuran output recall".to_string())];
        assert!(backfill_lifecycle(&facts, &other).is_empty(), "topik lain tidak menutup");
        let fix = vec![("2026-12-05".to_string(), "Menambahkan tool annotations readOnlyHint pada MCP".to_string())];
        let out = backfill_lifecycle(&facts, &fix);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].1, "episode penyelesai");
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
