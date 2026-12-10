//! Pemilih indeks episode berkeranjang untuk konteks awal sesi dan `project_context`.
//!
//! Indeks yang hanya berisi N episode terbaru dipenuhi observasi hari ini, sehingga
//! keputusan minggu lalu yang masih berlaku tidak pernah tampil. Kuota dibagi tiga:
//! terbaru (perilaku sekarang), keputusan & aturan (dalam jendela waktu), dan yang sering
//! diceritakan ulang/dirujuk. Kuota yang tidak terisi dikembalikan ke keranjang terbaru.

use std::collections::HashSet;

use memory_core::model::Episode;

/// Pembagian kuota indeks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Quotas {
    pub recent: usize,
    pub decisions: usize,
    pub frequent: usize,
}

impl Quotas {
    /// Bagi `total` menurut persentase keranjang keputusan & sering dirujuk; sisanya terbaru.
    /// Keranjang dengan persentase non-nol mendapat minimal 1 bila `total` >= 3.
    pub fn split(total: usize, decisions_pct: usize, frequent_pct: usize) -> Self {
        if total == 0 {
            return Self { recent: 0, decisions: 0, frequent: 0 };
        }
        let share = |pct: usize| if pct == 0 || total < 3 { 0 } else { (total * pct.min(100) / 100).max(1) };
        let decisions = share(decisions_pct).min(total - 1);
        let frequent = share(frequent_pct).min(total.saturating_sub(decisions + 1));
        Self { recent: total - decisions - frequent, decisions, frequent }
    }

    pub fn total(&self) -> usize {
        self.recent + self.decisions + self.frequent
    }
}

/// Episode bertipe keputusan/aturan: layak bertahan lebih lama di indeks.
pub fn is_rule_episode(e: &Episode) -> bool {
    matches!(e.obs_type.as_deref(), Some("decision" | "lesson" | "dead_end")) || !e.decisions.is_empty()
}

/// Hasil pemilihan, per keranjang dan tanpa duplikat antar keranjang.
#[derive(Debug, Clone, Default)]
pub struct Picked {
    pub recent: Vec<Episode>,
    pub decisions: Vec<Episode>,
    pub frequent: Vec<Episode>,
}

impl Picked {
    pub fn len(&self) -> usize {
        self.recent.len() + self.decisions.len() + self.frequent.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Semua episode terpilih, urutan keranjang: terbaru, keputusan, sering dirujuk.
    pub fn all(&self) -> impl Iterator<Item = &Episode> {
        self.recent.iter().chain(self.decisions.iter()).chain(self.frequent.iter())
    }
}

/// Pilih indeks dari tiga kolam kandidat.
///
/// - `recent`: kandidat urut terbaru dulu (sudah tersaring proyek/status oleh pemanggil);
/// - `rules`: kandidat keputusan/aturan dalam jendela waktu, terbaru dulu;
/// - `frequent`: kandidat urut `retell_count` menurun.
///
/// Keranjang keputusan & sering dirujuk diisi dari kolamnya masing-masing tanpa episode
/// yang sudah masuk keranjang terbaru; kuota yang tersisa kembali ke keranjang terbaru.
pub fn pick_index(recent: &[Episode], rules: &[Episode], frequent: &[Episode], q: Quotas) -> Picked {
    let mut used: HashSet<&str> = HashSet::new();
    let mut out = Picked::default();
    for e in recent.iter().take(q.recent) {
        if used.insert(e.id.as_str()) {
            out.recent.push(e.clone());
        }
    }
    for e in rules.iter().filter(|e| is_rule_episode(e)) {
        if out.decisions.len() >= q.decisions {
            break;
        }
        if used.insert(e.id.as_str()) {
            out.decisions.push(e.clone());
        }
    }
    for e in frequent.iter().filter(|e| e.retell_count > 0) {
        if out.frequent.len() >= q.frequent {
            break;
        }
        if used.insert(e.id.as_str()) {
            out.frequent.push(e.clone());
        }
    }
    let spare = q.total().saturating_sub(out.len());
    if spare > 0 {
        let extra: Vec<Episode> = recent.iter().filter(|e| !used.contains(e.id.as_str())).take(spare).cloned().collect();
        out.recent.extend(extra);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use memory_core::model::Decision;

    fn ep(id: &str, obs: Option<&str>, retell: u32) -> Episode {
        let mut e: Episode = serde_json::from_value(serde_json::json!({"id": id, "subject": "s", "source_id": "x", "text": id})).unwrap();
        e.obs_type = obs.map(str::to_string);
        e.retell_count = retell;
        e
    }

    #[test]
    fn quotas_split_and_small_totals() {
        assert_eq!(Quotas::split(30, 30, 20), Quotas { recent: 15, decisions: 9, frequent: 6 });
        assert_eq!(Quotas::split(15, 30, 20), Quotas { recent: 8, decisions: 4, frequent: 3 });
        assert_eq!(Quotas::split(2, 30, 20), Quotas { recent: 2, decisions: 0, frequent: 0 });
        assert_eq!(Quotas::split(10, 0, 0), Quotas { recent: 10, decisions: 0, frequent: 0 });
        assert_eq!(Quotas::split(0, 30, 20).total(), 0);
        assert_eq!(Quotas::split(3, 100, 100).total(), 3);
    }

    #[test]
    fn picks_old_decisions_without_duplicates_and_refills_spare() {
        let recent: Vec<Episode> = (0..20).map(|i| ep(&format!("r{i}"), Some("change"), 0)).collect();
        let mut old = ep("old-dec", Some("change"), 0);
        old.decisions.push(Decision { situation: "a".into(), action: "b".into(), reason: None, quote: None, decided_by: None });
        // recent[0] sudah di keranjang terbaru; "noise" bukan keputusan.
        let rules = vec![recent[0].clone(), old, ep("old-lesson", Some("lesson"), 0), ep("noise", Some("change"), 0)];
        let freq = vec![ep("hot", Some("discovery"), 4), recent[1].clone()];
        let p = pick_index(&recent, &rules, &freq, Quotas { recent: 5, decisions: 3, frequent: 2 });
        let ids: Vec<&str> = p.all().map(|e| e.id.as_str()).collect();
        assert_eq!(p.decisions.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), ["old-dec", "old-lesson"]);
        assert_eq!(p.frequent.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), ["hot"]);
        // 1 slot keputusan + 1 slot sering dirujuk yang kosong kembali ke terbaru.
        assert_eq!(p.recent.len(), 7, "{ids:?}");
        assert_eq!(p.len(), 10);
        let uniq: HashSet<&&str> = ids.iter().collect();
        assert_eq!(uniq.len(), ids.len(), "tanpa duplikat: {ids:?}");
    }
}
