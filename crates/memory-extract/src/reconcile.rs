//! Rekonsiliasi fakta bitemporal (fungsi murni, tanpa I/O).
//!
//! Fakta baru dibandingkan dengan fakta yang sudah ada untuk entitas &
//! kategori yang sama. Fakta lama TIDAK pernah dihapus atau ditimpa:
//! - objek sama & periode bersinggungan  -> bukti digabung (fakta diperkuat);
//! - objek beda & eksklusif & berurutan  -> fakta lama ditutup `valid_to`,
//!   dihubungkan `superseded_by` / `supersedes`;
//! - objek beda & eksklusif & tidak bisa diurutkan -> keduanya `conflict`,
//!   masuk antrean review manusia.

use chrono::NaiveDate;
use serde_json::json;

use memory_core::model::{Evidence, Fact, FactStatus, ReviewItem, ReviewKind, ReviewStatus};
use memory_core::text::normalize;

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Insert(Box<Fact>),
    /// Perbarui fakta yang sudah ada (seluruh record baru).
    Update(Box<Fact>),
    Review(Box<ReviewItem>),
}

/// Toleransi tumpang tindih akibat batas waktu kabur (mis. "umur 20" vs "2000").
const FUZZY_OVERLAP_DAYS: i64 = 400;

fn date(s: &Option<String>) -> Option<NaiveDate> {
    s.as_deref().and_then(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").ok())
}

fn iso(d: NaiveDate) -> String {
    d.format("%Y-%m-%d").to_string()
}

pub fn same_object(a: &Fact, b: &Fact) -> bool {
    match (&a.object_entity, &b.object_entity) {
        (Some(x), Some(y)) => x == y,
        _ => normalize(&a.object_text) == normalize(&b.object_text),
    }
}

/// Rentang [from, to] dengan batas terbuka bila tidak diketahui.
fn overlaps(a: &Fact, b: &Fact) -> bool {
    let (af, at, bf, bt) = (date(&a.valid_from), date(&a.valid_to), date(&b.valid_from), date(&b.valid_to));
    let a_before_b_ends = match (af, bt) {
        (Some(x), Some(y)) => x <= y,
        _ => true,
    };
    let b_before_a_ends = match (bf, at) {
        (Some(x), Some(y)) => x <= y,
        _ => true,
    };
    a_before_b_ends && b_before_a_ends
}

fn merge_evidence(into: &mut Fact, from: &Fact) {
    for ev in &from.evidence {
        if !into.evidence.iter().any(|e| e.episode_id == ev.episode_id && e.quote == ev.quote) {
            into.evidence.push(Evidence { episode_id: ev.episode_id.clone(), quote: ev.quote.clone() });
        }
    }
    into.confidence = (into.confidence.max(from.confidence) + 0.05).min(0.99);
    // Perluas rentang bila fakta baru memberi batas yang lebih awal/lambat.
    if let (Some(nf), cur) = (date(&from.valid_from), date(&into.valid_from))
        && cur.is_none_or(|c| nf < c)
    {
        into.valid_from = Some(iso(nf));
    }
    if into.valid_to.is_some() {
        match (date(&from.valid_to), from.ongoing) {
            (_, true) => {
                into.valid_to = None;
                into.ongoing = true;
            }
            (Some(nt), _) if date(&into.valid_to).is_some_and(|c| nt > c) => into.valid_to = Some(iso(nt)),
            _ => {}
        }
    }
}

/// Kategori teknis/koleksi di mana satu entitas secara alami memiliki banyak
/// fakta aktif sekaligus (tidak saling menggantikan hanya karena kategorinya sama).
pub fn is_non_exclusive_category(category: &str) -> bool {
    matches!(
        category.trim().to_lowercase().as_str(),
        "arsitektur"
            | "infrastruktur"
            | "komponen"
            | "konvensi_kode"
            | "konvensi"
            | "aturan_bisnis"
            | "bug_fix"
            | "bugfix"
            | "workflow"
            | "proyek"
            | "tech_stack"
            | "preferensi_tool"
            | "fitur"
            | "peristiwa"
            | "hobi"
            | "kepemilikan"
            | "usaha"
            | "keputusan"
            | "pelajaran"
    )
}

fn conflict_review(a: &Fact, b: &Fact, now: &str) -> ReviewItem {
    ReviewItem {
        id: crate::det_id(&["conflict", &a.id, &b.id]),
        subject: a.subject.clone(),
        kind: ReviewKind::Conflict,
        summary: format!(
            "Dua fakta '{}' bertentangan: \"{}\" ({}) vs \"{}\" ({}). Waktunya tidak bisa diurutkan.",
            a.category,
            a.object_text,
            a.time.label(),
            b.object_text,
            b.time.label()
        ),
        targets: vec![a.id.clone(), b.id.clone()],
        payload: json!({
            "existing": a.id,
            "new": b.id,
            "fact_old": {
                "id": a.id,
                "predicate": a.predicate,
                "object_text": a.object_text,
                "category": a.category,
                "time": a.time.label(),
                "quote": a.evidence.first().map(|e| e.quote.as_str()).unwrap_or(""),
            },
            "fact_new": {
                "id": b.id,
                "predicate": b.predicate,
                "object_text": b.object_text,
                "category": b.category,
                "time": b.time.label(),
                "quote": b.evidence.first().map(|e| e.quote.as_str()).unwrap_or(""),
            },
        }),
        status: ReviewStatus::Open,
        note: None,
        created_at: now.to_string(),
        resolved_at: None,
    }
}

/// Tutup `older` sebelum `newer` dimulai dan hubungkan keduanya.
fn supersede(older: &mut Fact, newer: &mut Fact) {
    if let Some(nf) = date(&newer.valid_from) {
        let close = nf.pred_opt().unwrap_or(nf);
        let should_close = older.valid_to.is_none() || date(&older.valid_to).is_some_and(|t| t >= nf);
        if should_close {
            older.valid_to = Some(iso(close));
            older.ongoing = false;
        }
    }
    if older.superseded_by.is_none() {
        older.superseded_by = Some(newer.id.clone());
    }
    if newer.supersedes.is_none() {
        newer.supersedes = Some(older.id.clone());
    }
}

enum Order {
    /// existing sebelum new
    ExistingFirst,
    NewFirst,
    Conflict,
}

fn order(e: &Fact, n: &Fact) -> Order {
    let (ef, et, nf, nt) = (date(&e.valid_from), date(&e.valid_to), date(&n.valid_from), date(&n.valid_to));
    match (ef, nf) {
        (Some(ef), Some(nf)) => {
            if (ef - nf).num_days().abs() <= 30 {
                return Order::Conflict;
            }
            let (older_to, newer_from, existing_first) = if ef < nf { (et, nf, true) } else { (nt, ef, false) };
            // Tumpang tindih besar antara rentang tertutup = klaim bertentangan.
            if let Some(ot) = older_to
                && (ot - newer_from).num_days() > FUZZY_OVERLAP_DAYS
            {
                return Order::Conflict;
            }
            if existing_first { Order::ExistingFirst } else { Order::NewFirst }
        }
        // Satu sisi hanya punya batas akhir ("dulu"): urut bila akhirnya sebelum awal sisi lain.
        (None, Some(nf)) => match et {
            Some(et) if et < nf => Order::ExistingFirst,
            _ => Order::Conflict,
        },
        (Some(ef), None) => match nt {
            Some(nt) if nt < ef => Order::NewFirst,
            _ => Order::Conflict,
        },
        (None, None) => Order::Conflict,
    }
}

/// Rekonsiliasi `new` terhadap `existing` (fakta aktif/konflik dengan entitas
/// & kategori sama). `existing` diperbarui di tempat agar fakta berikutnya di
/// transaksi yang sama melihat keadaan terbaru.
pub fn reconcile(mut new: Fact, existing: &mut Vec<Fact>, now: &str) -> Vec<Action> {
    if is_non_exclusive_category(&new.category) {
        new.exclusive = false;
    }
    let mut actions = Vec::new();
    let related: Vec<usize> = existing
        .iter()
        .enumerate()
        .filter(|(_, e)| {
            e.entity_id == new.entity_id && e.category == new.category && matches!(e.status, FactStatus::Active | FactStatus::Conflict)
        })
        .map(|(i, _)| i)
        .collect();

    // 1. Objek sama & periode bersinggungan: perkuat fakta lama.
    for &i in &related {
        if same_object(&existing[i], &new) && overlaps(&existing[i], &new) && new.status == FactStatus::Active {
            merge_evidence(&mut existing[i], &new);
            actions.push(Action::Update(Box::new(existing[i].clone())));
            return actions;
        }
    }

    // 2. Objek berbeda untuk kategori eksklusif.
    if new.exclusive && new.status == FactStatus::Active {
        for &i in &related {
            let e = &existing[i];
            if same_object(e, &new) || !e.exclusive || e.status != FactStatus::Active {
                continue;
            }
            match order(e, &new) {
                Order::ExistingFirst => {
                    let mut e = existing[i].clone();
                    supersede(&mut e, &mut new);
                    existing[i] = e.clone();
                    actions.push(Action::Update(Box::new(e)));
                }
                Order::NewFirst => {
                    let mut e = existing[i].clone();
                    supersede(&mut new, &mut e);
                    existing[i] = e.clone();
                    actions.push(Action::Update(Box::new(e)));
                }
                Order::Conflict => {
                    let mut e = existing[i].clone();
                    e.status = FactStatus::Conflict;
                    new.status = FactStatus::Conflict;
                    existing[i] = e.clone();
                    actions.push(Action::Update(Box::new(e.clone())));
                    actions.push(Action::Review(Box::new(conflict_review(&e, &new, now))));
                }
            }
        }
    }

    existing.push(new.clone());
    actions.insert(0, Action::Insert(Box::new(new)));
    actions
}

// ---------------------------------------------------------------------------
// Siklus hidup lintas kategori: fakta status yang usang ditutup.
//
// `reconcile` hanya menggantikan fakta dalam (entitas, kategori) eksklusif yang sama.
// Dua jenis fakta proyek lolos dari situ dan menumpuk sebagai "berlaku" padahal sudah
// tidak benar: (1) versi ("dideploy ke v0.3.0" tetap berlaku di samping "rilis v0.9.1"),
// (2) masalah ("memiliki bug pada tool recall") setelah diperbaiki. Penutupan tidak
// menghapus apa pun: fakta lama diberi `valid_to` sehingga tampil sebagai riwayat.
// ---------------------------------------------------------------------------

/// Kata yang menandai fakta tentang versi/rilis.
const VERSION_WORDS: &[&str] = &["versi", "version", "rilis", "release", "released", "dideploy", "deploy", "deployed", "dirilis"];
/// Kata yang menandai fakta masalah/keadaan yang bisa selesai.
const PROBLEM_WORDS: &[&str] = &[
    "bug",
    "keterbatasan",
    "kelemahan",
    "masalah",
    "mengalami",
    "error",
    "gagal",
    "rusak",
    "macet",
    "bocor",
    "membengkak",
    "lambat",
    "issue",
    "limitation",
    "broken",
    "kekurangan",
    "belum",
    "tanpa",
    "patch",
];
/// Predikat fakta baru yang menandai penyelesaian.
const RESOLVE_WORDS: &[&str] = &[
    "memperbaiki",
    "diperbaiki",
    "perbaikan",
    "mengatasi",
    "diatasi",
    "menyelesaikan",
    "diselesaikan",
    "menambahkan",
    "ditambahkan",
    "fixed",
    "fix",
    "resolved",
    "added",
    "mengimplementasikan",
    "diimplementasikan",
    "implementasi",
    "menerapkan",
    "diterapkan",
    "implemented",
];
/// Kata yang menandai rencana/usulan: teks seperti "Rencana perbaikan X" belum menyelesaikan X.
const PLAN_WORDS: &[&str] =
    &["rencana", "berencana", "merencanakan", "direncanakan", "usulan", "mengusulkan", "diusulkan", "proposal", "plan", "planned", "todo"];
/// Frasa yang menyatakan masalah SUDAH selesai ("retell_count tidak lagi terinflasi").
const RESOLVED_STATE_PHRASES: &[&str] = &["tidak lagi", "sudah tidak", "no longer", "sudah diperbaiki", "telah diperbaiki"];
/// Jenis episode yang dianggap menyelesaikan masalah yang topiknya sama.
pub const RESOLVING_OBS_TYPES: &[&str] = &["bugfix", "fitur", "feature", "perubahan", "change", "refactor"];
/// Token topik yang harus sama antara fakta masalah dan penyelesainya.
const RESOLVE_MIN_TOPIC_HITS: usize = 2;

/// Versi semver pertama di `s` (`v0.9.1`, `1.2`), sebagai deret angka untuk dibandingkan.
pub fn version_in(s: &str) -> Option<Vec<u64>> {
    s.split(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | '(' | ')' | '"' | '\'' | '`')).find_map(|w| {
        let w = w.trim_end_matches(['.', ':']);
        let w = w.strip_prefix(['v', 'V']).unwrap_or(w);
        let parts: Vec<&str> = w.split('.').collect();
        if parts.len() < 2 || parts.iter().any(|p| p.is_empty() || !p.chars().all(|c| c.is_ascii_digit())) {
            return None;
        }
        parts.iter().map(|p| p.parse().ok()).collect()
    })
}

fn words(s: &str) -> Vec<String> {
    normalize(s).split_whitespace().map(str::to_string).collect()
}

fn has_word(s: &str, set: &[&str]) -> bool {
    words(s).iter().any(|w| set.contains(&w.as_str()))
}

fn fact_text(f: &Fact) -> String {
    format!("{} {}", f.predicate, f.object_text)
}

/// Fakta versi: punya nomor versi dan kata versi/rilis/deploy.
fn version_fact(f: &Fact) -> Option<Vec<u64>> {
    let t = fact_text(f);
    if has_word(&t, VERSION_WORDS) { version_in(&t) } else { None }
}

/// Fakta yang menyatakan masalah atau ketiadaan yang bisa selesai. Fakta yang justru
/// melaporkan perbaikan ("bug_fix: retell_count tidak lagi terinflasi") BUKAN masalah:
/// dulu kata "bug" di predikat `bug_fix` membuatnya ditutup oleh episode bugfix bertopik
/// sama pada hari yang sama, sehingga perbaikan yang masih berlaku tampil sebagai riwayat.
pub fn is_problem_fact(f: &Fact) -> bool {
    // Predikat "bug_fix" hanyalah label kategori yang disalin LLM: bukan bukti masalah ("bug")
    // maupun bukti penyelesaian ("fix"); yang menentukan adalah isi pernyataannya.
    let t = fact_text(f).replace("bug_fix", " ").replace("bugfix", " ");
    if reports_resolved_state(&t) {
        return false;
    }
    has_word(&t, PROBLEM_WORDS) || memory_core::text::is_absence_claim(&t)
}

/// Teks yang menyatakan sesuatu sudah diperbaiki/selesai (kata perbaikan atau "tidak lagi").
fn reports_resolved_state(text: &str) -> bool {
    let padded = format!(" {} ", normalize(text));
    has_word(text, RESOLVE_WORDS) || RESOLVED_STATE_PHRASES.iter().any(|p| padded.contains(&format!(" {p} ")))
}

/// Teks episode (judul + ringkasan) yang melaporkan penyelesaian: memuat kata seperti
/// "memperbaiki", "perbaikan", "ditambahkan", "mengimplementasikan", dan bukan rencana.
pub fn text_reports_resolution(text: &str) -> bool {
    has_word(text, RESOLVE_WORDS) && !has_word(text, PLAN_WORDS)
}

/// Apakah episode (jenis + judul/ringkasan) menyelesaikan masalah bertopik sama. Jenis
/// bugfix/fitur/perubahan/refactor selalu; jenis lain (temuan, keputusan, tanpa jenis) bila
/// teksnya melaporkan penyelesaian. Dulu episode "temuan" berjudul "Implementasi Kurasi
/// Manual" tidak dihitung, sehingga fakta "tidak memiliki jalur kurasi manual" tetap berlaku.
pub fn is_resolving_episode(obs_type: Option<&str>, title_summary: &str) -> bool {
    let t = obs_type.map(|t| t.trim().to_lowercase()).unwrap_or_default();
    if matches!(t.as_str(), "dead_end" | "session_summary") {
        return false;
    }
    RESOLVING_OBS_TYPES.contains(&t.as_str()) || text_reports_resolution(title_summary)
}

/// Token topik (stem, tanpa stopword & kata penanda masalah) untuk mencocokkan masalah dengan penyelesainya.
fn topic_stems(s: &str) -> std::collections::HashSet<String> {
    memory_core::text::content_tokens(s)
        .into_iter()
        .filter(|w| !PROBLEM_WORDS.contains(&w.as_str()) && !RESOLVE_WORDS.contains(&w.as_str()) && !VERSION_WORDS.contains(&w.as_str()))
        .map(|w| memory_core::text::stem_word(&w))
        .collect()
}

fn close_on(f: &mut Fact, day: &str, by: Option<&str>) {
    let mut close = NaiveDate::parse_from_str(day, "%Y-%m-%d").ok().and_then(|d| d.pred_opt()).map(iso).unwrap_or_else(|| day.to_string());
    // Diselesaikan pada hari yang sama dengan awalnya: tutup di hari itu, jangan sebelum mulai.
    if let Some(from) = f.valid_from.as_deref().filter(|v| v.len() == 10 && close.as_str() < *v) {
        close = from.to_string();
    }
    f.valid_to = Some(close);
    f.ongoing = false;
    if f.superseded_by.is_none() {
        f.superseded_by = by.map(str::to_string);
    }
}

/// Fakta lama (dari `entity_facts`) yang harus ditutup karena fakta baru `new_facts`
/// atau episode penyelesai (`resolver` = judul + ringkasan episode bugfix/fitur).
/// `day` = tanggal episode (ISO). Fungsi murni; hasilnya salinan fakta yang diperbarui.
pub fn lifecycle_updates(entity_facts: &[Fact], new_facts: &[Fact], resolver: Option<&str>, day: &str) -> Vec<Fact> {
    let new_ids: std::collections::HashSet<&str> = new_facts.iter().map(|f| f.id.as_str()).collect();
    let mut out: Vec<Fact> = Vec::new();
    for old in entity_facts.iter().filter(|f| f.is_current() && !new_ids.contains(f.id.as_str())) {
        // 1. Slot versi: versi lebih baru untuk entitas yang sama menutup versi lama.
        if let Some(ov) = version_fact(old)
            && let Some(newer) = new_facts
                .iter()
                .filter(|n| n.entity_id == old.entity_id && n.is_current())
                .find(|n| version_fact(n).is_some_and(|nv| nv > ov))
        {
            let mut c = old.clone();
            close_on(&mut c, day, Some(&newer.id));
            out.push(c);
            continue;
        }
        // 2. Masalah yang topiknya disebut oleh penyelesai.
        if !is_problem_fact(old) {
            continue;
        }
        let topic = topic_stems(&old.object_text);
        if topic.len() < RESOLVE_MIN_TOPIC_HITS {
            continue;
        }
        let hits = |text: &str| topic.intersection(&topic_stems(text)).count();
        let by_fact = new_facts
            .iter()
            .filter(|n| n.entity_id == old.entity_id && n.is_current() && has_word(&n.predicate, RESOLVE_WORDS))
            .find(|n| hits(&fact_text(n)) >= RESOLVE_MIN_TOPIC_HITS);
        if let Some(n) = by_fact {
            let mut c = old.clone();
            close_on(&mut c, day, Some(&n.id));
            out.push(c);
        } else if resolver.is_some_and(|r| hits(r) >= RESOLVE_MIN_TOPIC_HITS) {
            let mut c = old.clone();
            close_on(&mut c, day, None);
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use memory_core::model::FactKind;
    use memory_core::time::TimeRef;

    fn f(id: &str, obj: &str, from: Option<&str>, to: Option<&str>) -> Fact {
        Fact {
            id: id.into(),
            subject: "s".into(),
            entity_id: "self".into(),
            predicate: "mendukung".into(),
            category: "afiliasi_politik".into(),
            object_entity: None,
            object_text: obj.into(),
            kind: FactKind::Preference,
            exclusive: true,
            time: TimeRef::Unknown,
            valid_from: from.map(Into::into),
            valid_to: to.map(Into::into),
            ongoing: to.is_none() && from.is_some(),
            time_confidence: 0.8,
            observed_at: "2024-05-01".into(),
            confidence: 0.8,
            evidence: vec![Evidence { episode_id: format!("ep-{id}"), quote: "q".into() }],
            status: FactStatus::Active,
            superseded_by: None,
            supersedes: None,
            created_at: String::new(),
            verified_at: None,
        }
    }

    fn pf(id: &str, pred: &str, obj: &str) -> Fact {
        Fact {
            entity_id: "engram".into(),
            predicate: pred.into(),
            category: "proyek".into(),
            object_text: obj.into(),
            exclusive: false,
            valid_from: Some("2026-12-01".into()),
            ongoing: false,
            kind: FactKind::Fact,
            ..f(id, obj, None, None)
        }
    }

    #[test]
    fn newer_version_closes_older_version_across_categories() {
        let mut old = pf("v3", "dideploy ke versi", "v0.3.0");
        old.category = "infrastruktur".into();
        let unrelated = pf("db", "memegang database", "SurrealKV 2.1");
        let new = pf("v9", "memiliki rilis", "v0.9.1");
        let up = lifecycle_updates(&[old, unrelated], std::slice::from_ref(&new), None, "2026-12-09");
        assert_eq!(up.len(), 1, "{up:?}");
        assert_eq!(up[0].id, "v3");
        assert_eq!(up[0].valid_to.as_deref(), Some("2026-12-08"));
        assert_eq!(up[0].superseded_by.as_deref(), Some("v9"));
        // Versi lebih lama tidak menutup yang lebih baru.
        assert!(lifecycle_updates(&[new], &[pf("v1", "dirilis sebagai versi", "v0.1")], None, "2026-12-09").is_empty());
        assert_eq!(version_in("rilis v0.9.1."), Some(vec![0, 9, 1]));
        assert_eq!(version_in("berjalan di port 8080"), None);
    }

    #[test]
    fn bugfix_episode_or_fix_fact_closes_matching_problem_fact() {
        let bug = pf("bug", "memiliki bug pada", "tool MCP recall yang mengirim payload besar");
        let other = pf("lambat", "mengalami", "build SurrealDB yang lambat");
        let keep = pf("arsi", "menggunakan", "jalur lokal");
        assert!(is_problem_fact(&bug) && !is_problem_fact(&keep));
        // Episode bugfix yang topiknya sama menutup; topik lain tidak tersentuh.
        let up = lifecycle_updates(
            &[bug.clone(), other.clone(), keep.clone()],
            &[],
            Some("Perbaikan recall MCP: stopword dan payload bounded"),
            "2026-12-09",
        );
        assert_eq!(up.iter().map(|f| f.id.as_str()).collect::<Vec<_>>(), vec!["bug"]);
        assert_eq!(up[0].superseded_by, None);
        // Fakta baru berpredikat perbaikan juga menutup dan ditautkan.
        let fix = pf("fix", "memperbaiki bug", "payload besar tool recall");
        let up = lifecycle_updates(&[bug.clone(), other], std::slice::from_ref(&fix), None, "2026-12-09");
        assert_eq!(up.len(), 1);
        assert_eq!(up[0].superseded_by.as_deref(), Some("fix"));
        // Tanpa penyelesai, tidak ada yang ditutup.
        assert!(lifecycle_updates(&[bug], &[], None, "2026-12-09").is_empty());
    }

    #[test]
    fn fix_fact_is_not_a_problem_and_never_closes_before_it_starts() {
        // Kasus nyata f:c722be85 (2026-12-10): "Engram bug_fix retell_count tidak lagi terinflasi ..."
        // dianggap fakta masalah karena kata "bug", lalu ditutup episode bugfix hari yang sama.
        let mut fixed = pf("rc", "bug_fix", "retell_count tidak lagi terinflasi karena snapshot dokumen impor ulang");
        fixed.category = "bug_fix".into();
        fixed.valid_from = Some("2026-12-10".into());
        assert!(!is_problem_fact(&fixed));
        let up = lifecycle_updates(
            std::slice::from_ref(&fixed),
            &[],
            Some("Perbaikan retell_count menggelembung akibat snapshot dokumen"),
            "2026-12-10",
        );
        assert!(up.is_empty(), "{up:?}");
        // Masalah yang masih terbuka di kategori bug_fix tetap masalah.
        let mut open = pf("rp", "bug_fix", "repoint_entity tidak memindahkan ProjectMeta");
        open.category = "bug_fix".into();
        assert!(is_problem_fact(&pf("k", "tidak memiliki", "jalur kurasi manual")));
        // Masalah yang dimulai dan diselesaikan pada hari yang sama ditutup di hari itu.
        open.object_text = "bug repoint_entity tidak memindahkan ProjectMeta".into();
        open.valid_from = Some("2026-12-09".into());
        let up = lifecycle_updates(&[open], &[], Some("Perbaikan repoint_entity memindahkan ProjectMeta"), "2026-12-09");
        assert_eq!(up.len(), 1);
        assert_eq!(up[0].valid_to.as_deref(), Some("2026-12-09"));
    }

    #[test]
    fn resolving_episode_needs_type_or_completed_non_plan_text() {
        assert!(is_resolving_episode(Some("bugfix"), "apa saja"));
        assert!(is_resolving_episode(Some("discovery"), "Implementasi Kurasi Manual Entitas"));
        assert!(!is_resolving_episode(Some("discovery"), "Rencana perbaikan kurasi manual"));
        assert!(!is_resolving_episode(None, "Kendala sinkronisasi entitas"));
        assert!(!is_resolving_episode(Some("dead_end"), "Mencoba memperbaiki X lewat Y, gagal"));
    }

    fn find<'a>(v: &'a [Fact], id: &str) -> &'a Fact {
        v.iter().find(|x| x.id == id).unwrap()
    }

    #[test]
    fn party_a_at_20_then_party_b_at_40() {
        let mut ex = vec![];
        reconcile(f("a", "Partai A", Some("1999-03-10"), None), &mut ex, "now");
        let acts = reconcile(f("b", "Partai B", Some("2019-03-10"), None), &mut ex, "now");
        assert!(acts.iter().all(|a| !matches!(a, Action::Review(_))));
        let a = find(&ex, "a");
        let b = find(&ex, "b");
        assert_eq!(a.valid_to.as_deref(), Some("2019-03-09"));
        assert_eq!(a.superseded_by.as_deref(), Some("b"));
        assert_eq!(b.supersedes.as_deref(), Some("a"));
        assert!(b.is_current() && !a.is_current());
        assert!(a.valid_at("2005-01-01") && !b.valid_at("2005-01-01"));
    }

    #[test]
    fn same_story_in_reverse_order() {
        let mut ex = vec![];
        reconcile(f("b", "Partai B", Some("2019-03-10"), None), &mut ex, "now");
        reconcile(f("a", "Partai A", Some("1999-03-10"), None), &mut ex, "now");
        let a = find(&ex, "a");
        assert_eq!(a.valid_to.as_deref(), Some("2019-03-09"));
        assert_eq!(a.superseded_by.as_deref(), Some("b"));
        assert!(find(&ex, "b").is_current());
    }

    #[test]
    fn dulu_vs_sekarang_is_sequential() {
        let mut ex = vec![];
        // "dulu Partai A" -> Past: end = observed-1
        reconcile(f("a", "Partai A", None, Some("2024-04-30")), &mut ex, "now");
        let acts = reconcile(f("b", "Partai B", Some("2024-05-01"), None), &mut ex, "now");
        assert!(acts.iter().all(|a| !matches!(a, Action::Review(_))), "{acts:?}");
        assert_eq!(find(&ex, "a").superseded_by.as_deref(), Some("b"));
    }

    #[test]
    fn undated_contradiction_goes_to_review() {
        let mut ex = vec![];
        reconcile(f("a", "Partai A", None, None), &mut ex, "now");
        let acts = reconcile(f("b", "Partai B", None, None), &mut ex, "now");
        assert!(acts.iter().any(|a| matches!(a, Action::Review(_))));
        assert_eq!(find(&ex, "a").status, FactStatus::Conflict);
        assert_eq!(find(&ex, "b").status, FactStatus::Conflict);
    }

    #[test]
    fn overlapping_closed_ranges_conflict_but_fuzzy_edges_do_not() {
        let mut ex = vec![];
        reconcile(f("a", "Partai A", Some("1999-01-01"), Some("2010-12-31")), &mut ex, "now");
        let acts = reconcile(f("b", "Partai B", Some("2005-01-01"), Some("2019-12-31")), &mut ex, "now");
        assert!(acts.iter().any(|a| matches!(a, Action::Review(_))));

        let mut ex = vec![];
        reconcile(f("a", "Partai A", Some("1999-01-01"), Some("2005-06-30")), &mut ex, "now");
        let acts = reconcile(f("b", "Partai B", Some("2005-01-01"), None), &mut ex, "now");
        assert!(acts.iter().all(|a| !matches!(a, Action::Review(_))));
        assert_eq!(find(&ex, "a").valid_to.as_deref(), Some("2004-12-31"));
    }

    #[test]
    fn retold_fact_strengthens_instead_of_duplicating() {
        let mut ex = vec![];
        reconcile(f("a", "Partai A", Some("1999-03-10"), None), &mut ex, "now");
        let acts = reconcile(f("a2", "partai a", None, None), &mut ex, "now");
        assert_eq!(acts.len(), 1);
        assert!(matches!(&acts[0], Action::Update(x) if x.id == "a" && x.evidence.len() == 2));
        assert_eq!(ex.len(), 1);
    }

    #[test]
    fn non_exclusive_facts_coexist() {
        let mut ex = vec![];
        let mut a = f("a", "memancing", Some("1990-01-01"), None);
        a.exclusive = false;
        a.category = "hobi".into();
        let mut b = f("b", "berkebun", Some("1995-01-01"), None);
        b.exclusive = false;
        b.category = "hobi".into();
        reconcile(a, &mut ex, "now");
        reconcile(b, &mut ex, "now");
        assert!(ex.iter().all(|x| x.is_current()));
    }
}
