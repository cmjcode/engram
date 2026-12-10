//! Pemilih indeks episode berkeranjang untuk konteks awal sesi dan `project_context`.
//!
//! Indeks yang hanya berisi N episode terbaru dipenuhi observasi hari ini, sehingga
//! keputusan minggu lalu yang masih berlaku tidak pernah tampil. Kuota dibagi tiga:
//! terbaru (perilaku sekarang), keputusan & aturan (dalam jendela waktu), dan yang sering
//! diceritakan ulang/dirujuk. Kuota yang tidak terisi dikembalikan ke keranjang terbaru.

use std::collections::{HashMap, HashSet};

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

/// Token topik (tanpa stopword, di-stem) dari judul + ringkasan episode.
fn topic_stems(e: &Episode) -> HashSet<String> {
    let text = if e.summary.is_empty() {
        format!("{} {}", e.title, e.text.chars().take(400).collect::<String>())
    } else {
        format!("{} {}", e.title, e.summary)
    };
    memory_core::text::content_tokens(&text).iter().map(|w| memory_core::text::stem_word(w)).collect()
}

/// Bagian token topik yang sama, relatif terhadap episode yang lebih pendek (0..1).
pub fn topic_overlap(a: &Episode, b: &Episode) -> f32 {
    let (ta, tb) = (topic_stems(a), topic_stems(b));
    let small = ta.len().min(tb.len());
    if small == 0 {
        return 0.0;
    }
    ta.intersection(&tb).count() as f32 / small as f32
}

/// Ambang [`topic_overlap`] untuk dua observasi dari sesi yang sama.
const NEAR_DUP_SAME_SESSION: f32 = 0.45;
/// Ambang untuk dua episode proyek yang sama pada hari yang sama (sesi berbeda/tanpa sesi).
const NEAR_DUP_SAME_DAY: f32 = 0.6;

/// Dua episode yang mencatat hal yang sama: satu perbaikan pernah tercatat dua kali dari dua
/// giliran sesi yang sama ("Perbaikan retell_count menggelembung..." dan "Perbaiki inflasi
/// retell_count..."), memakan dua baris indeks untuk satu informasi. Hanya dibandingkan bila
/// asalnya dekat (sesi sama, atau proyek & hari sama); ringkasan sesi tidak pernah dianggap kembar.
pub fn near_duplicate_episode(a: &Episode, b: &Episode) -> bool {
    if a.id == b.id {
        return true;
    }
    let summary = |e: &Episode| e.obs_type.as_deref() == Some("session_summary");
    if summary(a) || summary(b) {
        return false;
    }
    let same_session = a.session_id.is_some() && a.session_id == b.session_id;
    let same_day = a.project.is_some() && a.project == b.project && a.index_date() == b.index_date();
    let need = if same_session {
        NEAR_DUP_SAME_SESSION
    } else if same_day {
        NEAR_DUP_SAME_DAY
    } else {
        return false;
    };
    topic_overlap(a, b) >= need
}

/// Buang episode yang hampir kembar dengan episode sebelumnya dalam daftar (urutan dipertahankan,
/// yang lebih dulu menang).
pub fn dedup_near_duplicates(eps: Vec<Episode>) -> Vec<Episode> {
    let mut out: Vec<Episode> = Vec::with_capacity(eps.len());
    for e in eps {
        if !out.iter().any(|k| near_duplicate_episode(k, &e)) {
            out.push(e);
        }
    }
    out
}

/// Pilih indeks dari tiga kolam kandidat.
///
/// - `recent`: kandidat urut terbaru dulu (sudah tersaring proyek/status oleh pemanggil);
/// - `rules`: kandidat keputusan/aturan dalam jendela waktu, terbaru dulu;
/// - `frequent`: kandidat urut `retell_count` menurun.
///
/// Keranjang keputusan & sering dirujuk diisi dari kolamnya masing-masing tanpa episode
/// yang sudah masuk keranjang terbaru; kuota yang tersisa kembali ke keranjang terbaru.
/// Observasi "terbaru" paling banyak dari satu sesi/sumber. Satu sesi perbaikan bisa
/// menghasilkan belasan pecahan mikro (15 baris "Terbaru" semuanya dari sesi 10 Des), sehingga
/// sesi lain dan keputusan lama tidak terlihat sama sekali.
pub const MAX_RECENT_PER_SESSION: usize = 3;

/// Kunci pengelompokan observasi per sesi agent, atau per sumber bila bukan dari sesi.
fn session_key(e: &Episode) -> &str {
    e.session_id.as_deref().filter(|s| !s.is_empty()).unwrap_or(e.source_id.as_str())
}

pub fn pick_index(recent: &[Episode], rules: &[Episode], frequent: &[Episode], q: Quotas) -> Picked {
    let mut used: HashSet<&str> = HashSet::new();
    let mut out = Picked::default();
    let mut per_session: HashMap<String, usize> = HashMap::new();
    let mut session_room = |e: &Episode| {
        let n = per_session.entry(session_key(e).to_string()).or_default();
        *n += 1;
        *n <= MAX_RECENT_PER_SESSION
    };
    // Episode yang hampir kembar dengan yang sudah terpilih dilewati (dan ditandai terpakai).
    let fresh = |out: &Picked, e: &Episode| !out.all().any(|k| near_duplicate_episode(k, e));
    let mut recent_iter = recent.iter();
    for e in recent_iter.by_ref() {
        if out.recent.len() >= q.recent {
            break;
        }
        if !used.contains(e.id.as_str()) && fresh(&out, e) && session_room(e) {
            used.insert(e.id.as_str());
            out.recent.push(e.clone());
        }
    }
    for e in rules.iter().filter(|e| is_rule_episode(e)) {
        if out.decisions.len() >= q.decisions {
            break;
        }
        if used.insert(e.id.as_str()) && fresh(&out, e) {
            out.decisions.push(e.clone());
        }
    }
    for e in frequent.iter().filter(|e| e.retell_count > 0) {
        if out.frequent.len() >= q.frequent {
            break;
        }
        if used.insert(e.id.as_str()) && fresh(&out, e) {
            out.frequent.push(e.clone());
        }
    }
    let mut spare = q.total().saturating_sub(out.len());
    for e in recent.iter() {
        if spare == 0 {
            break;
        }
        if !used.contains(e.id.as_str()) && fresh(&out, e) && session_room(e) {
            used.insert(e.id.as_str());
            out.recent.push(e.clone());
            spare -= 1;
        }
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

    fn obs(id: &str, session: &str, title: &str, summary: &str) -> Episode {
        let mut e = ep(id, Some("bugfix"), 0);
        e.session_id = Some(session.into());
        e.project = Some("ENGRAM".into());
        e.title = title.into();
        e.summary = summary.into();
        e.time_start = Some("2026-12-10".into());
        e
    }

    #[test]
    fn near_duplicate_observations_of_one_fix_collapse() {
        // Pasangan nyata ENGRAM 2026-12-10, sesi bd7b3397 giliran #3 dan #4.
        let a = obs(
            "a",
            "s1",
            "Perbaikan retell_count menggelembung akibat double-counting",
            "Temuan: `retell_count` mencapai 10.504 karena snapshot dokumen yang diimpor ulang dan setiap giliran sesi agent dihitung sebagai 'penceritaan ulang', lalu rollup `compact` menjumlahkannya lagi secara bertingkat (double-counting). Perbaikan: penambahan hitungan diperbaiki di kode, dan hitungan lama yang terlanjur menggelembung dibereskan lewat `engram repair`.",
        );
        let b = obs(
            "b",
            "s1",
            "Perbaiki inflasi retell_count pada snapshot dokumen",
            "Perbaikan akar masalah `retell_count` yang membengkak (terlihat hingga 10.504) karena snapshot dokumen impor ulang dan giliran sesi agen pada topik yang sama dihitung sebagai retelling. Logika diperbaiki agar hanya sumber percakapan dan biografi yang dihitung sebagai retelling, serta perintah `engram repair` ditambahkan untuk menghitung ulang nilai yang terinflasi.",
        );
        // Observasi lain dari sesi yang sama: topik berbeda, harus tetap terpisah.
        let c = obs(
            "c",
            "s1",
            "Indeks sesi dan prinsip hilang dari project_context akibat anggaran token",
            "Bagian awal project_context (pelajaran, fakta, keputusan) menghabiskan anggaran token sehingga indeks sesi dan prinsip tidak pernah tampil; kini tiap bagian punya jatah persentase.",
        );
        let d = obs(
            "d",
            "s1",
            "Perbaiki deteksi proyek untuk folder scratch tanpa git",
            "detect_project kini mengembalikan None untuk folder scratch tanpa .git atau manifest, sehingga sesi di /tmp tidak membuat proyek palsu.",
        );
        assert!(near_duplicate_episode(&a, &b), "overlap {}", topic_overlap(&a, &b));
        for (x, y) in [(&a, &c), (&b, &c), (&a, &d), (&c, &d)] {
            assert!(!near_duplicate_episode(x, y), "{} vs {}: {}", x.id, y.id, topic_overlap(x, y));
        }
        // Sesi berbeda di hari berbeda: tidak dibandingkan sama sekali.
        let mut far = b.clone();
        far.id = "far".into();
        far.session_id = Some("s2".into());
        far.time_start = Some("2026-12-01".into());
        assert!(!near_duplicate_episode(&a, &far));
        let picked = pick_index(&[a.clone(), b, c, d], &[], &[], Quotas { recent: 4, decisions: 0, frequent: 0 });
        assert_eq!(picked.recent.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), vec!["a", "c", "d"]);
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
        // Tiap observasi dari sesi berbeda (batas per sesi diuji terpisah).
        let recent: Vec<Episode> = (0..20)
            .map(|i| {
                let mut e = ep(&format!("r{i}"), Some("change"), 0);
                e.session_id = Some(format!("s{i}"));
                e
            })
            .collect();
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

    #[test]
    fn one_session_cannot_flood_recent_observations() {
        // Kasus nyata: 15 baris "Terbaru" semuanya pecahan mikro satu sesi perbaikan.
        let mut recent: Vec<Episode> = (0..12)
            .map(|i| {
                let mut e = ep(&format!("mikro{i}"), Some("bugfix"), 0);
                let words = [
                    "parser",
                    "gudang",
                    "jaringan",
                    "kompilasi",
                    "antrian",
                    "sertifikat",
                    "migrasi",
                    "grafik",
                    "kunci",
                    "laporan",
                    "sensor",
                    "katalog",
                ];
                e.text = format!("{} {}{i} {}{i}", words[i], words[(i + 5) % 12], words[(i + 7) % 12]);
                e.session_id = Some("sesi-besar".into());
                e
            })
            .collect();
        let mut other = ep("sesi-lain", Some("decision"), 0);
        other.session_id = Some("sesi-kecil".into());
        recent.push(other);
        let p = pick_index(&recent, &[], &[], Quotas { recent: 8, decisions: 0, frequent: 0 });
        let ids: Vec<&str> = p.recent.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids.iter().filter(|id| id.starts_with("mikro")).count(), MAX_RECENT_PER_SESSION, "{ids:?}");
        assert!(ids.contains(&"sesi-lain"), "{ids:?}");
    }
}
