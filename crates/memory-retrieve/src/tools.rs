//! Tool baca tingkat tinggi untuk agent dan UI.

use std::collections::{HashMap, HashSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use memory_core::kin::{KinEdge, infer_kin};
use memory_core::model::*;
use memory_core::text::truncate_chars;
use memory_llm::{ChatRequest, Message, ModelRole, cosine};
use memory_store::{EpisodeFilter, VectorIndex};

use crate::recall::{FactView, RecallQuery, RecallResult, fact_view};
use crate::{Result, Retriever};

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct EpisodeRef {
    pub id: String,
    pub title: String,
    pub time: String,
    pub time_start: Option<String>,
    /// Tanggal indeks ([`Episode::index_date`]): sama di semua tool.
    #[serde(default)]
    pub date: String,
    pub excerpt: String,
    #[serde(default)]
    pub obs_type: Option<String>,
    #[serde(default)]
    pub project: Option<String>,
    /// Perkiraan token bila teks penuh diambil.
    #[serde(default)]
    pub approx_tokens: usize,
}

impl From<&Episode> for EpisodeRef {
    fn from(e: &Episode) -> Self {
        Self {
            id: e.id.clone(),
            title: e.title.clone(),
            time: e.time_label(),
            time_start: e.time_start.clone(),
            date: e.index_date(),
            excerpt: if e.summary.is_empty() { e.text.chars().take(300).collect() } else { e.summary.clone() },
            obs_type: e.obs_type.clone(),
            project: e.project.clone(),
            approx_tokens: e.approx_tokens(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct KinView {
    pub person_id: String,
    pub name: String,
    /// "pakde", "cucu", ... relatif terhadap entitas yang ditanyakan.
    pub relation: String,
    pub term: String,
    pub inferred: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct WhoIs {
    pub entity: Entity,
    /// Hubungan dengan subjek memori, mis. "pakde".
    pub relation_to_subject: Option<String>,
    pub current_facts: Vec<FactView>,
    pub history: Vec<FactView>,
    pub kin: Vec<KinView>,
    pub episodes: Vec<EpisodeRef>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct TreeNode {
    pub id: String,
    pub name: String,
    pub gender: Option<memory_core::Gender>,
    pub is_self: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct TreeEdge {
    pub from: String,
    pub to: String,
    pub relation: memory_core::KinRelation,
    pub label: String,
    pub inferred: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct FamilyTree {
    pub nodes: Vec<TreeNode>,
    pub edges: Vec<TreeEdge>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct TimelineItem {
    /// episode | fact_start | fact_end
    pub kind: String,
    pub date: Option<String>,
    pub label: String,
    pub id: String,
    pub life_phase: Option<String>,
    pub time: String,
    #[serde(default)]
    pub obs_type: Option<String>,
    #[serde(default)]
    pub project: Option<String>,
    #[serde(default)]
    pub approx_tokens: usize,
    /// Episode jangkar (mode `timeline(anchor)`).
    #[serde(default)]
    pub anchor: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct Timeline {
    pub items: Vec<TimelineItem>,
    pub phases: Vec<LifePhase>,
    /// Episode tanpa waktu yang bisa diurutkan.
    pub undated: Vec<EpisodeRef>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct PrincipleView {
    pub principle: Principle,
    pub evidence: Vec<EpisodeRef>,
    pub relevance: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct PersonaContext {
    pub system_prompt: String,
    pub age_at_reference: Option<u32>,
    pub found: bool,
    pub recall: RecallResult,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ProjectContext {
    pub project: String,
    pub found: bool,
    pub entity: Option<Entity>,
    pub current_facts: Vec<FactView>,
    pub history_facts: Vec<FactView>,
    pub decisions: Vec<Decision>,
    pub principles: Vec<PrincipleView>,
    pub episodes: Vec<EpisodeRef>,
    /// Konvensi, koreksi, dan jebakan proyek yang berulang.
    #[serde(default)]
    pub lessons: Vec<Lesson>,
    /// Metadata pengguna: repositori, catatan dengan tautan `[[...]]`, tag grup.
    #[serde(default)]
    pub meta: Option<ProjectMeta>,
    /// Remote/nama repositori git (isian pengguna, atau terdeteksi dari `.git/config`).
    #[serde(default)]
    pub repo: Option<String>,
    /// Proyek terkait: tautan `[[...]]` dari catatan/episode proyek ini lalu backlink dari proyek lain.
    #[serde(default)]
    pub related: Vec<String>,
    /// Proyek yang saling menyebut tanpa tautan eksplisit (dari entitas proyek di episode), maks. 5.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub related_auto: Vec<String>,
    /// Konteks seluruh grup proyek (tag bersama, mis. `#VOLTUNES`): peta repo lain,
    /// arsitektur bersama dari proyek payung, konvensi lintas repo, sesi terbaru.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<crate::GroupContext>,
    /// Ringkasan konteks siap pakai untuk AI coding agent.
    pub context: String,
    /// ID butir yang benar-benar tampil di `context` (setelah urutan & anggaran).
    #[serde(default)]
    pub refs: ContextRefs,
}

/// ID butir yang dirender ke teks konteks, agar klien bisa merujuk/mengoreksinya
/// (`get_episodes`, `compact(fact_rejections)`, `curate_lesson`) tanpa menerima daftar penuh.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ContextRefs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entity_id: Option<String>,
    #[serde(default)]
    pub facts: Vec<String>,
    #[serde(default)]
    pub lessons: Vec<String>,
    #[serde(default)]
    pub principles: Vec<String>,
    #[serde(default)]
    pub episodes: Vec<String>,
}

/// Jumlah baris indeks episode di `project_context`.
const PC_INDEX_EPISODES: usize = 15;
/// Episode proyek lain yang menyebut entitas proyek ini: hanya sebagai rujukan, sedikit.
const PC_MENTION_EPISODES: usize = 3;
/// Fakta di mana proyek hanya menjadi objek ("Tabular terintegrasi dengan Engram").
const PC_MAX_OBJECT_FACTS: usize = 5;
/// Dua pernyataan fakta dengan kemiripan (dua arah) setinggi ini dianggap kembar.
const FACT_DUP_SIMILARITY: f32 = 0.85;
/// Dua prinsip dengan kemiripan teks setinggi ini dianggap kembar.
const PRINCIPLE_DUP_SIMILARITY: f32 = 0.8;
/// Cosine inti kalimat dua prinsip yang dianggap redaksi lain dari pola yang sama.
pub const PRINCIPLE_DUP_COSINE: f32 = 0.88;
/// Fakta `bug_fix` lebih tua dari ini turun ke akhir daftar (kemungkinan sudah selesai).
const STALE_BUGFIX_DAYS: i64 = 30;

fn similar_both_ways(a: &str, b: &str) -> f32 {
    use memory_core::text::semantic_text_similarity as sim;
    sim(a, b).min(sim(b, a))
}

/// Urutan kategori fakta di konteks proyek: arsitektur & stack dulu, peristiwa terakhir.
fn category_rank(category: &str, valid_from: Option<&str>, stale_before: &str) -> u8 {
    match category {
        "arsitektur" => 0,
        "tech_stack" => 1,
        "konvensi_kode" => 2,
        "aturan_bisnis" => 3,
        "infrastruktur" => 4,
        "workflow" => 5,
        "komponen" | "proyek" => 6,
        "bug_fix" if valid_from.is_some_and(|d| d < stale_before) => 9,
        "bug_fix" => 7,
        _ => 8,
    }
}

/// Susun fakta proyek: fakta dengan pelaku = proyek dulu, fakta di mana proyek hanya objek
/// dibatasi; kembar dibuang (yang terbaru dipertahankan); urut kategori lalu terbaru.
pub fn arrange_project_facts(facts: Vec<FactView>, is_actor: impl Fn(&FactView) -> bool, today: &str) -> (Vec<FactView>, Vec<FactView>) {
    let stale_before = chrono::NaiveDate::parse_from_str(today, "%Y-%m-%d")
        .map(|d| (d - chrono::Duration::days(STALE_BUGFIX_DAYS)).format("%Y-%m-%d").to_string())
        .unwrap_or_default();
    let mut facts = facts;
    // Terbaru dulu agar dedup mempertahankan versi terbaru.
    facts.sort_by(|a, b| b.valid_from.cmp(&a.valid_from));
    let mut kept: Vec<FactView> = Vec::new();
    for f in facts {
        if kept.iter().any(|k| k.id == f.id || similar_both_ways(&k.statement, &f.statement) >= FACT_DUP_SIMILARITY) {
            continue;
        }
        kept.push(f);
    }
    let rank = |f: &FactView| (crate::is_event_fact(&f.category), category_rank(&f.category, f.valid_from.as_deref(), &stale_before));
    let (mut actor, mut object): (Vec<FactView>, Vec<FactView>) = kept.into_iter().partition(|f| is_actor(f));
    // sort_by_key stabil: di dalam kategori yang sama urutan terbaru dipertahankan.
    actor.sort_by_key(rank);
    object.sort_by_key(rank);
    object.truncate(PC_MAX_OBJECT_FACTS);
    (actor, object)
}

/// Tanpa satu pun token topik yang sama, prinsip baru lolos bila kemiripan embedding-nya
/// melampaui ambang dengan margin ini (keterkaitan semantik murni yang kuat).
pub const PRINCIPLE_STRONG_MARGIN: f32 = 0.10;
/// Episode yang diambil sebelum disaring bila `timeline` diberi jendela waktu.
const TIMELINE_WINDOW_FETCH: usize = 500;

/// Prinsip yang skornya tertinggal lebih dari ini dari prinsip teratas dibuang.
pub const PRINCIPLE_RELATIVE_GAP: f32 = 0.08;
/// Seberapa jauh (dalam simpangan baku, di atas median semua prinsip) sebuah prinsip harus
/// menonjol agar lolos tanpa kata topik bersama. Kosinus absolut tidak bisa dipercaya: untuk
/// situasi umum ("menguji kualitas retrieval sistem memori") SEMUA prinsip mendapat 0,53-0,59
/// (median 0,51, puncak z = 2,5), sedangkan kecocokan sejati hanya 0,54-0,64 tetapi z = 3,2-4,4.
pub const PRINCIPLE_STANDOUT_Z: f32 = 3.0;
/// Dengan ≥ 2 kata topik bersama, prinsip cukup menonjol sejauh ini (satu kata: tengah-tengah
/// antara ini dan [`PRINCIPLE_STANDOUT_Z`]). Tetap di atas puncak derau (z ≈ 2,5): dulu 2,0,
/// sehingga "mengembalikan found true" memunculkan prinsip multi-tenant "mengembalikan
/// 'record not found'" (z 2,63, dua kata kebetulan). Prinsip relevan nyata: z 3,3-4,3.
pub const PRINCIPLE_LEXICAL_Z: f32 = 2.75;
/// Tanpa kata topik bersama, menonjol secara skor-z saja belum cukup: kosinus absolut juga
/// harus setinggi ini. Untuk situasi yang jauh dari semua prinsip median-nya rendah (0,33),
/// sehingga kosinus derau 0,45 sudah z 3,4 ("export PDF Tauri" → prinsip kunci versi Docker).
/// Kecocokan sejati di vault nyata: kosinus 0,50-0,64; derau teratas tanpa kata bersama: 0,445-0,48.
pub const PRINCIPLE_SEMANTIC_FLOOR: f32 = 0.50;
/// Di bawah jumlah prinsip ini distribusi terlalu kecil untuk skor-z; dipakai aturan margin.
const PRINCIPLE_Z_MIN_POPULATION: usize = 8;

fn topic_stems(s: &str) -> HashSet<String> {
    memory_core::text::content_tokens(s).iter().map(|w| memory_core::text::stem_word(w)).collect()
}

/// Jumlah token topik (tanpa stopword, di-stem) yang sama antara `query` dan `text`.
pub fn lexical_hits(query: &str, text: &str) -> usize {
    topic_stems(query).intersection(&topic_stems(text)).count()
}

/// Stem yang muncul di lebih dari 5% teks (min. 3 teks) dari `texts`. Di kumpulan prinsip
/// kata seperti "pengembangan", "sistem", atau "guna" ("kegunaan" ~ "penggunaan") ada di
/// puluhan prinsip, sehingga kecocokan pada kata itu bukan bukti satu topik: dulu task
/// "evaluasi kegunaan engram" memunculkan prinsip UI egui dan Android WebView karena "guna".
pub fn common_stems<'a>(texts: impl IntoIterator<Item = &'a str>) -> HashSet<String> {
    let mut df: HashMap<String, usize> = HashMap::new();
    let mut n = 0usize;
    for t in texts {
        n += 1;
        for st in topic_stems(t) {
            *df.entry(st).or_default() += 1;
        }
    }
    let limit = (n / 20).max(3);
    df.into_iter().filter(|(_, c)| *c > limit).map(|(st, _)| st).collect()
}

/// [`lexical_hits`] tanpa stem umum (`common`, lihat [`common_stems`]).
pub fn rare_lexical_hits(query: &str, text: &str, common: &HashSet<String>) -> usize {
    topic_stems(query).intersection(&topic_stems(text)).filter(|st| !common.contains(*st)).count()
}

/// Teks prinsip untuk pencocokan leksikal.
pub fn principle_lexical_text(p: &memory_core::model::Principle) -> String {
    format!("{} {}", p.statement, p.domain)
}

/// Saring prinsip berskor embedding. Semua pernyataan prinsip berpola sama ("Dalam
/// pengembangan X, ia ..."), sehingga cosine antar-prinsip menumpuk di rentang sempit
/// (~0,30-0,55) dan ambang absolut saja nyaris tidak menyaring. Aturannya:
/// - cosine ≥ `min`;
/// - ada token topik yang sama dengan situasi, atau cosine ≥ `min` + [`PRINCIPLE_STRONG_MARGIN`];
/// - cosine tidak tertinggal lebih dari [`PRINCIPLE_RELATIVE_GAP`] dari yang teratas.
///
/// Masukan `(butir, cosine, token_sama)`; keluaran urut cosine menurun.
///
/// Dengan cukup banyak prinsip (≥ 8, yaitu semua prinsip subjek), "kuat" diukur relatif:
/// skor-z terhadap median & simpangan baku seluruh masukan ([`PRINCIPLE_STANDOUT_Z`],
/// [`PRINCIPLE_LEXICAL_Z`]). Karena itu masukan harus seluruh prinsip, bukan yang sudah disaring.
pub fn filter_principle_scores<T>(scored: Vec<(T, f32, usize)>, min: f32) -> Vec<(T, f32)> {
    let z_of = standout_scorer(scored.iter().map(|(_, c, _)| *c).collect());
    let mut pass: Vec<(T, f32)> = scored
        .into_iter()
        .filter(|(_, c, hits)| {
            if *c < min {
                return false;
            }
            match z_of(*c) {
                // Satu kata bersama ("memori") belum topik yang sama: butuh lebih menonjol.
                Some(z) => {
                    (z >= PRINCIPLE_STANDOUT_Z && (*hits > 0 || *c >= PRINCIPLE_SEMANTIC_FLOOR))
                        || (*hits >= 2 && z >= PRINCIPLE_LEXICAL_Z)
                        || (*hits == 1 && z >= (PRINCIPLE_LEXICAL_Z + PRINCIPLE_STANDOUT_Z) / 2.0)
                }
                None => *hits > 0 || *c >= min + PRINCIPLE_STRONG_MARGIN,
            }
        })
        .map(|(t, c, _)| (t, c))
        .collect();
    pass.sort_by(|a, b| b.1.total_cmp(&a.1));
    let Some(top) = pass.first().map(|p| p.1) else { return pass };
    pass.retain(|(_, c)| *c >= top - PRINCIPLE_RELATIVE_GAP);
    pass
}

/// Fungsi skor-z (terhadap median dan simpangan baku `scores`), atau `None` bila populasinya
/// terlalu kecil / tanpa sebaran.
fn standout_scorer(mut v: Vec<f32>) -> impl Fn(f32) -> Option<f32> {
    v.sort_by(f32::total_cmp);
    let stats = (v.len() >= PRINCIPLE_Z_MIN_POPULATION).then(|| {
        let median = v[v.len() / 2];
        let mean = v.iter().sum::<f32>() / v.len() as f32;
        let sd = (v.iter().map(|x| (x - mean).powi(2)).sum::<f32>() / v.len() as f32).sqrt();
        (median, sd)
    });
    move |c| stats.filter(|(_, sd)| *sd > 1e-4).map(|(m, sd)| (c - m) / sd)
}

/// Buang judul Markdown yang tidak diikuti isi (anggaran habis tepat setelah judul ditulis,
/// atau bagian yang semua butirnya tersaring): judul kosong memboroskan token dan terlihat
/// seperti keluaran rusak bagi agent. Judul dianggap kosong bila baris berikutnya yang tidak
/// kosong adalah judul setingkat/lebih tinggi, atau akhir teks.
pub fn strip_empty_headings(text: &str) -> String {
    let level = |l: &str| {
        let t = l.trim_start();
        let n = t.chars().take_while(|c| *c == '#').count();
        (n > 0 && t[n..].starts_with(' ')).then_some(n)
    };
    let lines: Vec<&str> = text.lines().collect();
    let mut keep = vec![true; lines.len()];
    // Dari belakang: level judul berikutnya yang dipertahankan (None = ada isi / akhir).
    let mut next: Option<Option<usize>> = None; // None = akhir teks
    for i in (0..lines.len()).rev() {
        let l = lines[i];
        if l.trim().is_empty() {
            continue;
        }
        match level(l) {
            Some(h) => {
                let empty = match next {
                    None => true,
                    Some(Some(nh)) => nh <= h,
                    Some(None) => false,
                };
                if empty {
                    keep[i] = false;
                } else {
                    next = Some(Some(h));
                }
            }
            None => next = Some(None),
        }
    }
    let mut out = String::new();
    for (i, l) in lines.iter().enumerate() {
        if keep[i] {
            out.push_str(l);
            out.push('\n');
        }
    }
    // Rapikan baris kosong berlebih yang tertinggal.
    while out.contains("\n\n\n") {
        out = out.replace("\n\n\n", "\n\n");
    }
    out
}

/// Panjang maksimum kalimat aturan pelajaran di indeks.
const LESSON_RULE_CHARS: usize = 170;
/// Panjang maksimum pemicu (`applicability`) pelajaran di indeks.
const LESSON_WHEN_CHARS: usize = 70;

fn topic_set(s: &str) -> HashSet<String> {
    memory_core::text::content_tokens(s).iter().map(|w| memory_core::text::stem_word(w)).collect()
}

/// Satu baris indeks pelajaran yang bisa langsung dipakai: judul saja sering samar
/// ("Kompleksitas Repointing Entitas"), jadi kalimat pertama `detail` ditambahkan sebagai
/// aturan bila menambah informasi, plus pemicunya (`applicability`).
/// Kalimat pertama: berakhir di titik yang diikuti spasi/akhir teks, atau baris baru. Titik di
/// dalam kode (`root.join(f)`, `lib.rs`) bukan akhir kalimat; dulu pelajaran terpotong di "(root".
fn first_sentence(text: &str) -> &str {
    let t = text.trim();
    let line = t.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    let end = line.char_indices().find(|(i, c)| *c == '.' && line[i + 1..].chars().next().is_none_or(char::is_whitespace)).map(|(i, _)| i);
    end.map_or(line, |i| &line[..i]).trim()
}

/// Potong ke `max` karakter di batas kata (dengan `…`), bukan di tengah kata.
fn truncate_words(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let cut: String = s.chars().take(max).collect();
    let at_word = cut.rfind(char::is_whitespace).filter(|i| *i > max / 2).map_or(cut.as_str(), |i| &cut[..i]);
    format!("{}…", at_word.trim_end_matches([',', ';', ':', '(', ' ']))
}

pub fn lesson_line(l: &Lesson) -> String {
    let n = if l.occurrences > 1 { format!(" (x{})", l.occurrences) } else { String::new() };
    let first = first_sentence(&l.detail);
    let title_t = topic_set(&l.title);
    let first_t = topic_set(first);
    let adds_info = !first_t.is_empty() && first_t.difference(&title_t).count() * 2 >= first_t.len();
    let rule = if adds_info { format!(": {}", truncate_words(first, LESSON_RULE_CHARS)) } else { String::new() };
    let when = l.applicability.trim();
    let when = if when.is_empty() { String::new() } else { format!(" (saat: {})", truncate_chars(when, LESSON_WHEN_CHARS)) };
    format!("- [{}] {}{n}{rule}{when} ls:{}", l.kind.label_id(), l.title.trim(), l.id)
}

/// Pelajaran yang topik judulnya hampir sama dengan pelajaran sebelumnya (urutan masukan =
/// peringkat) dibuang dari tampilan: mis. "Pastikan ruang disk cukup sebelum build" dan
/// "Cek ruang disk sebelum build tes besar". Tidak mengubah data.
pub fn dedup_lessons<'a>(lessons: impl IntoIterator<Item = &'a Lesson>) -> Vec<&'a Lesson> {
    let mut out: Vec<(&Lesson, HashSet<String>)> = Vec::new();
    for l in lessons {
        let t = topic_set(&l.title);
        let dup = out.iter().any(|(_, o)| {
            let shared = o.intersection(&t).count();
            let small = o.len().min(t.len()).max(1);
            shared >= LESSON_DUP_MIN_SHARED && shared * 2 >= small
        });
        if !dup {
            out.push((l, t));
        }
    }
    out.into_iter().map(|(l, _)| l).collect()
}

/// Token topik judul minimum yang sama agar dua pelajaran dianggap kembar.
const LESSON_DUP_MIN_SHARED: usize = 3;

/// Buang prinsip kembar (urutan masukan dipertahankan), ambil maks. `max`.
pub fn dedup_principles(views: impl IntoIterator<Item = PrincipleView>, max: usize) -> Vec<PrincipleView> {
    let mut out: Vec<PrincipleView> = Vec::new();
    for v in views {
        if out.len() >= max {
            break;
        }
        let core = |p: &PrincipleView| memory_core::text::principle_core(&p.principle.statement).to_string();
        // Dua redaksi distilasi dari episode yang persis sama adalah prinsip yang sama, walau
        // kalimatnya cukup berbeda untuk lolos pembanding teks dan kosinus.
        fn evidence(p: &PrincipleView) -> HashSet<&str> {
            p.principle.evidence.iter().map(|e| e.episode_id.as_str()).collect()
        }
        let same_evidence = |o: &PrincipleView| !v.principle.evidence.is_empty() && evidence(o) == evidence(&v);
        if out.iter().any(|o| same_evidence(o) || similar_both_ways(&core(o), &core(&v)) >= PRINCIPLE_DUP_SIMILARITY) {
            continue;
        }
        out.push(v);
    }
    out
}

/// Opsi tool baca (anggaran & cakupan).
#[derive(Debug, Clone, Default)]
pub struct ToolOpts {
    /// Perkiraan token untuk teks konteks; `None` = `retrieval.tool_budget_tokens`.
    pub budget_tokens: Option<usize>,
    /// Jangan sertakan konteks grup proyek di `project_context` (bawaan: disertakan).
    pub skip_group: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Answer {
    pub answer: String,
    pub found: bool,
    pub citations: Vec<String>,
    pub context: String,
}

fn rel_label(k: &Kin, reverse: bool, gender: Option<memory_core::Gender>) -> String {
    let rel = if reverse { k.relation.inverse() } else { k.relation };
    let older = if reverse { k.older.map(|o| !o) } else { k.older };
    rel.label_id(gender, older).to_string()
}

/// Ambil `[ep:ID]` dari teks jawaban.
pub fn citations(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(i) = rest.find("[ep:") {
        let after = &rest[i + 4..];
        if let Some(j) = after.find(']') {
            let id = after[..j].trim().to_string();
            if !id.is_empty() && !out.contains(&id) {
                out.push(id);
            }
            rest = &after[j..];
        } else {
            break;
        }
    }
    out
}

impl Retriever {
    pub async fn find_entity(&self, subject: &str, name: &str) -> Result<Option<Entity>> {
        let mut c = self.store.entities_by_alias(subject, name).await?;
        c.sort_by_key(|e| std::cmp::Reverse(e.mention_count));
        if let Some(e) = c.into_iter().next() {
            return Ok(Some(e));
        }
        if let Ok(v) = self.embedder.embed_one(name).await {
            for h in self.store.vector_index().search("entity", subject, &v, 1, "status != 'merged'").await? {
                if h.similarity >= 0.6 {
                    return Ok(self.store.get_entity(&h.id).await?);
                }
            }
        }
        Ok(None)
    }

    pub async fn who_is(&self, subject: &str, name: &str) -> Result<Option<WhoIs>> {
        let Some(entity) = self.find_entity(subject, name).await? else { return Ok(None) };
        self.who_is_entity(subject, entity).await.map(Some)
    }

    pub async fn who_is_id(&self, subject: &str, entity_id: &str) -> Result<Option<WhoIs>> {
        match self.store.resolve_entity(entity_id).await? {
            Some(e) if e.subject == subject => self.who_is_entity(subject, e).await.map(Some),
            _ => Ok(None),
        }
    }

    async fn who_is_entity(&self, subject: &str, entity: Entity) -> Result<WhoIs> {
        let today = memory_core::time::today_iso();
        let mut names: HashMap<String, String> = HashMap::new();
        names.insert(entity.id.clone(), entity.name.clone());
        let mut current = Vec::new();
        let mut history = Vec::new();
        for f in self.store.facts_for_entity(&entity.id).await? {
            if matches!(f.status, FactStatus::Rejected | FactStatus::Quarantined) {
                continue;
            }
            let ename = match names.get(&f.entity_id) {
                Some(n) => n.clone(),
                None => {
                    let n = self.store.get_entity(&f.entity_id).await?.map(|e| e.name).unwrap_or_default();
                    names.insert(f.entity_id.clone(), n.clone());
                    n
                }
            };
            let v = fact_view(&f, &ename, &today);
            if v.current { current.push(v) } else { history.push(v) }
        }
        let tree = self.family_tree(subject).await?;
        let self_id = tree.nodes.iter().find(|n| n.is_self).map(|n| n.id.clone());
        let relation_to_subject =
            self_id.as_ref().and_then(|sid| tree.edges.iter().find(|e| e.from == entity.id && &e.to == sid).map(|e| e.label.clone()));
        let node_name: HashMap<&str, &str> = tree.nodes.iter().map(|n| (n.id.as_str(), n.name.as_str())).collect();
        let kin = tree
            .edges
            .iter()
            .filter(|e| e.to == entity.id)
            .map(|e| KinView {
                person_id: e.from.clone(),
                name: node_name.get(e.from.as_str()).copied().unwrap_or("?").to_string(),
                relation: e.label.clone(),
                term: String::new(),
                inferred: e.inferred,
            })
            .collect();
        // Terbaru dulu: pemanggil (MCP) memotong ke 10 teratas. Dulu yang terambil 20 terlama.
        let episodes = self.store.episodes_mentioning_latest(&entity.id, 20).await?.iter().map(EpisodeRef::from).collect();
        Ok(WhoIs { entity, relation_to_subject, current_facts: current, history, kin, episodes })
    }

    /// Silsilah: edge langsung plus relasi turunan (kakek, sepupu, mertua, ...).
    pub async fn family_tree(&self, subject: &str) -> Result<FamilyTree> {
        let kin = self.store.kin_for_subject(subject).await?;
        let mut ids: HashSet<String> = kin.iter().flat_map(|k| [k.from.clone(), k.to.clone()]).collect();
        if let Some(s) = self.store.get_subject(subject).await?.and_then(|s| s.self_entity) {
            ids.insert(s);
        }
        let mut nodes = Vec::new();
        let mut gender: HashMap<String, Option<memory_core::Gender>> = HashMap::new();
        for id in &ids {
            if let Some(e) = self.store.resolve_entity(id).await? {
                gender.insert(id.clone(), e.gender);
                nodes.push(TreeNode { id: id.clone(), name: e.name, gender: e.gender, is_self: e.is_self });
            }
        }
        nodes.sort_by(|a, b| b.is_self.cmp(&a.is_self).then(a.name.cmp(&b.name)));
        let mut edges: Vec<TreeEdge> = Vec::new();
        for k in &kin {
            let g = gender.get(&k.from).copied().flatten().or(k.gender);
            edges.push(TreeEdge {
                from: k.from.clone(),
                to: k.to.clone(),
                relation: k.relation,
                label: rel_label(k, false, g),
                inferred: false,
            });
            let g2 = gender.get(&k.to).copied().flatten();
            edges.push(TreeEdge {
                from: k.to.clone(),
                to: k.from.clone(),
                relation: k.relation.inverse(),
                label: rel_label(k, true, g2),
                inferred: false,
            });
        }
        let base: Vec<KinEdge> = kin.iter().map(|k| KinEdge { from: k.from.clone(), to: k.to.clone(), relation: k.relation }).collect();
        for e in infer_kin(&base) {
            if edges.iter().any(|x| x.from == e.from && x.to == e.to) {
                continue;
            }
            let g = gender.get(&e.from).copied().flatten();
            edges.push(TreeEdge {
                label: e.relation.label_id(g, None).to_string(),
                from: e.from,
                to: e.to,
                relation: e.relation,
                inferred: true,
            });
        }
        Ok(FamilyTree { nodes, edges })
    }

    pub async fn timeline(
        &self,
        subject: &str,
        entity: Option<&str>,
        phase: Option<&str>,
        from: Option<&str>,
        to: Option<&str>,
        limit: usize,
    ) -> Result<Timeline> {
        let limit = limit.clamp(1, 2000);
        let windowed = from.is_some() || to.is_some();
        // Dengan jendela waktu diambil lebih banyak lalu disaring: episode berentang tahun
        // ("2018–2026") dan episode "berlangsung" memotong hampir semua jendela, dan store
        // mengurutkan terlama dulu, sehingga dulu `limit` habis sebelum episode di dalam jendela.
        let fetch = if windowed { (limit * 4).clamp(TIMELINE_WINDOW_FETCH, 2000) } else { limit };
        let mut eps: Vec<Episode> = match entity {
            // Dulu jalur entitas mengabaikan `from`/`to`/`phase`: timeline ENGRAM "sejak 8 Des"
            // mengembalikan kejadian Juli-November.
            Some(name) => match self.find_entity(subject, name).await? {
                Some(e) if windowed || phase.is_some() => self
                    .store
                    .episodes_mentioning(&e.id, 2000)
                    .await?
                    .into_iter()
                    .filter(|ep| crate::recall::episode_in_window(ep, from, to))
                    .filter(|ep| phase.is_none_or(|ph| ep.life_phase.as_deref() == Some(ph)))
                    .collect(),
                // Tanpa jendela: `limit` episode TERBARU. Dulu store memberi yang terlama
                // (`time_start ASC LIMIT`), sehingga timeline ENGRAM limit 5 berisi rollup lama.
                Some(e) => {
                    let mut eps = self.store.episodes_mentioning_latest(&e.id, limit).await?;
                    eps.reverse();
                    eps
                }
                None => return Ok(Timeline::default()),
            },
            None => {
                let filter = EpisodeFilter {
                    status: Some(EpisodeStatus::Active),
                    life_phase: phase.map(str::to_string),
                    from: from.map(str::to_string),
                    to: to.map(str::to_string),
                    limit: fetch,
                    // Tanpa jendela, `limit` dipotong di store: ambil yang terbaru, bukan terlama.
                    latest_time_first: !windowed,
                    ..Default::default()
                };
                // Yang dimulai di dalam jendela lebih dulu (yang terbaru); episode berentang
                // panjang hanya pengisi.
                let mut eps = if from.is_some() {
                    let within = EpisodeFilter { starts_within: true, latest_time_first: true, limit, ..filter.clone() };
                    self.store.list_episodes(subject, &within).await?
                } else {
                    vec![]
                };
                if eps.len() < limit {
                    for e in self.store.list_episodes(subject, &filter).await? {
                        if !eps.iter().any(|x| x.id == e.id) {
                            eps.push(e);
                        }
                    }
                }
                eps
            }
        };
        eps.retain(|e| e.status == EpisodeStatus::Active);
        if windowed && eps.len() > limit {
            // Utamakan episode yang dimulai di dalam jendela; yang dimulai jauh sebelumnya
            // (rentang tahun) hanya mengisi sisa tempat.
            let starts_inside = |e: &Episode| from.is_none_or(|f| e.time_start.as_deref().is_some_and(|s| s >= f));
            // Di tiap kelompok yang terbaru yang disimpan: dulu dipotong dari depan, sehingga
            // "sejak 9 Des" limit 6 memberi episode 9 Des dan membuang 11 Des.
            let latest = |a: &Episode, b: &Episode| b.time_start.cmp(&a.time_start).then_with(|| b.created_at.cmp(&a.created_at));
            let (mut inside, mut outside): (Vec<Episode>, Vec<Episode>) = eps.into_iter().partition(|e| starts_inside(e));
            inside.sort_by(latest);
            outside.sort_by(latest);
            inside.extend(outside);
            inside.truncate(limit);
            eps = inside;
        }
        let mut items = Vec::new();
        let mut undated = Vec::new();
        for e in &eps {
            if e.time_start.is_none() && e.time_end.is_none() {
                undated.push(EpisodeRef::from(e));
                continue;
            }
            items.push(TimelineItem {
                kind: "episode".into(),
                date: Some(e.index_date()),
                label: if e.title.is_empty() { e.text.chars().take(80).collect() } else { e.title.clone() },
                id: e.id.clone(),
                life_phase: e.life_phase.clone(),
                time: e.time_label(),
                obs_type: e.obs_type.clone(),
                project: e.project.clone(),
                approx_tokens: e.approx_tokens(),
                anchor: false,
            });
        }
        if let Some(name) = entity
            && let Some(ent) = self.find_entity(subject, name).await?
        {
            let in_window = |d: &str| from.is_none_or(|f| d >= f) && to.is_none_or(|t| d <= t);
            for f in self.store.facts_for_entity(&ent.id).await? {
                if f.status != FactStatus::Active {
                    continue;
                }
                // Kejadian fakta di luar jendela tidak ikut (dulu fakta Juli muncul di "sejak 8 Des").
                let starts = f.valid_from.as_deref().filter(|d| in_window(d));
                let ends = f.valid_to.as_deref().filter(|d| in_window(d));
                if starts.is_none() && ends.is_none() {
                    continue;
                }
                let st = f.statement(&ent.name);
                if let Some(d) = starts {
                    items.push(TimelineItem {
                        kind: "fact_start".into(),
                        date: Some(d.to_string()),
                        label: format!("mulai: {st}"),
                        id: f.id.clone(),
                        life_phase: None,
                        time: f.time.label(),
                        obs_type: None,
                        project: None,
                        approx_tokens: 0,
                        anchor: false,
                    });
                }
                // Fakta satu hari: butir "mulai" sudah cukup, "berakhir" di hari yang sama hanya derau.
                if let Some(d) = ends.filter(|d| starts != Some(*d)) {
                    items.push(TimelineItem {
                        kind: "fact_end".into(),
                        date: Some(d.to_string()),
                        label: format!("berakhir: {st}"),
                        id: f.id.clone(),
                        life_phase: None,
                        time: f.time.label(),
                        obs_type: None,
                        project: None,
                        approx_tokens: 0,
                        anchor: false,
                    });
                }
            }
        }
        items.sort_by(|a, b| a.date.cmp(&b.date));
        // `limit` berlaku untuk seluruh kronologi, bukan hanya episode: dulu fakta entitas
        // ditambahkan di luar batas (limit 15 menjadi 40+ butir). Yang terbaru dipertahankan,
        // episode lebih dulu: perubahan fakta hanya pelengkap. Dulu fakta di tanggal yang sama
        // mengisi semua tempat sehingga timeline ENGRAM limit 5 tanpa satu episode pun.
        if items.len() > limit {
            let episodes = items.iter().filter(|i| i.kind == "episode").count();
            let mut keep_eps = episodes.min(limit);
            let mut keep_facts = limit - keep_eps;
            let mut kept: Vec<TimelineItem> = Vec::with_capacity(limit);
            for it in items.into_iter().rev() {
                let slot = if it.kind == "episode" { &mut keep_eps } else { &mut keep_facts };
                if *slot > 0 {
                    *slot -= 1;
                    kept.push(it);
                }
            }
            kept.reverse();
            items = kept;
        }
        undated.truncate(limit);
        Ok(Timeline { items, phases: self.store.list_life_phases(subject).await?, undated })
    }

    /// Kronologi di sekitar satu episode jangkar (urutan dibuat), dalam proyek yang sama
    /// bila jangkar punya proyek. `anchor` boleh `ep:<id>`.
    pub async fn timeline_around(
        &self,
        subject: &str,
        anchor: &str,
        before: usize,
        after: usize,
        project: Option<&str>,
    ) -> Result<Timeline> {
        let id = anchor.trim().trim_start_matches("ep:");
        let Some(a) = self.store.get_episode(id).await?.filter(|e| e.subject == subject) else {
            return Err(crate::RetrieveError::NotFound(format!("episode jangkar '{anchor}' tidak ada")));
        };
        let proj = project.map(str::to_string).or_else(|| a.project.clone());
        let names = match &proj {
            Some(p) => self.store.project_names(subject, p).await?,
            None => vec![],
        };
        let eps = self.store.episodes_around(subject, &a, &names, before.min(50), after.min(50)).await?;
        let items = eps
            .iter()
            .map(|e| TimelineItem {
                kind: "episode".into(),
                date: Some(e.index_date()),
                label: if e.title.is_empty() { e.text.chars().take(80).collect() } else { e.title.clone() },
                id: e.id.clone(),
                life_phase: e.life_phase.clone(),
                time: e.time_label(),
                obs_type: e.obs_type.clone(),
                project: e.project.clone(),
                approx_tokens: e.approx_tokens(),
                anchor: e.id == a.id,
            })
            .collect();
        Ok(Timeline { items, phases: vec![], undated: vec![] })
    }

    /// Embedding teks yang jarang berubah (pernyataan prinsip) dengan cache proses. Tanpa
    /// cache, setiap `principles(situation)` dan setiap konteks awal sesi meng-embed ulang
    /// ratusan pernyataan yang sama.
    pub(crate) async fn embed_cached(&self, texts: &[String]) -> std::result::Result<Vec<Vec<f32>>, memory_llm::LlmError> {
        static CACHE: std::sync::OnceLock<std::sync::Mutex<HashMap<String, Vec<f32>>>> = std::sync::OnceLock::new();
        let cache = CACHE.get_or_init(Default::default);
        let missing: Vec<String> = {
            let c = cache.lock().unwrap_or_else(|e| e.into_inner());
            let mut seen = HashSet::new();
            texts.iter().filter(|t| !c.contains_key(*t) && seen.insert((*t).clone())).cloned().collect()
        };
        if !missing.is_empty() {
            let vs = self.embedder.embed(&missing).await?;
            let mut c = cache.lock().unwrap_or_else(|e| e.into_inner());
            if c.len() > 20_000 {
                c.clear();
            }
            for (t, v) in missing.into_iter().zip(vs) {
                c.insert(t, v);
            }
        }
        let c = cache.lock().unwrap_or_else(|e| e.into_inner());
        Ok(texts.iter().map(|t| c.get(t).cloned().unwrap_or_default()).collect())
    }

    pub async fn principles(&self, subject: &str, situation: Option<&str>) -> Result<Vec<PrincipleView>> {
        Ok(self.principles_scored(subject, situation).await?.0)
    }

    /// Prinsip yang relevan dengan `situation`: relevansi embedding ≥
    /// `retrieval.principle_min_relevance`, tanpa kembar, maks. `max`. Bila embedding tidak
    /// tersedia relevansi tidak bisa diukur, jadi hasilnya kosong (lebih baik tidak ada
    /// daripada prinsip tak terkait); pemanggil boleh memakai fallback sendiri.
    pub async fn relevant_principles(&self, subject: &str, situation: &str, max: usize) -> Result<Vec<PrincipleView>> {
        Ok(self.relevant_principles_measured(subject, situation, max).await?.unwrap_or_default())
    }

    /// Seperti [`Self::relevant_principles`], tetapi `None` bila relevansi tidak bisa diukur
    /// (embedding gagal/timeout), agar tool bisa memberi tahu agen bahwa hasil kosong itu
    /// bukan "tidak ada prinsip relevan". Dulu keduanya sama-sama `[]`.
    pub async fn relevant_principles_measured(&self, subject: &str, situation: &str, max: usize) -> Result<Option<Vec<PrincipleView>>> {
        let (all, ranked) = self.principles_scored(subject, Some(situation)).await?;
        if !ranked {
            return Ok(if all.is_empty() { Some(vec![]) } else { None });
        }
        let texts: Vec<String> = all.iter().map(|p| principle_lexical_text(&p.principle)).collect();
        let common = common_stems(texts.iter().map(String::as_str));
        let scored = all
            .into_iter()
            .zip(texts)
            .map(|(p, text)| {
                let hits = rare_lexical_hits(situation, &text, &common);
                let c = p.relevance;
                (p, c, hits)
            })
            .collect();
        let kept = filter_principle_scores(scored, self.cfg.retrieval.principle_min_relevance);
        let lexical = dedup_principles(kept.into_iter().map(|(p, _)| p), usize::MAX);
        Ok(Some(self.dedup_principles_semantic(lexical, max).await?))
    }

    /// Buang prinsip yang maknanya sama dengan prinsip yang sudah dipilih (cosine inti kalimat
    /// ≥ [`PRINCIPLE_DUP_COSINE`]): distilasi bisa menghasilkan dua redaksi untuk pola yang sama.
    async fn dedup_principles_semantic(&self, views: Vec<PrincipleView>, max: usize) -> Result<Vec<PrincipleView>> {
        if views.len() < 2 {
            return Ok(views.into_iter().take(max).collect());
        }
        let cores: Vec<String> = views.iter().map(|v| memory_core::text::principle_core(&v.principle.statement).to_string()).collect();
        let Ok(vecs) = self.embed_cached(&cores).await else { return Ok(views.into_iter().take(max).collect()) };
        let mut out: Vec<PrincipleView> = Vec::new();
        let mut kept_vecs: Vec<&Vec<f32>> = Vec::new();
        for (v, vec) in views.into_iter().zip(vecs.iter()) {
            if out.len() >= max {
                break;
            }
            if kept_vecs.iter().any(|k| cosine(k, vec) >= PRINCIPLE_DUP_COSINE) {
                continue;
            }
            kept_vecs.push(vec);
            out.push(v);
        }
        Ok(out)
    }

    /// (prinsip urut relevansi, `true` bila relevansi dari embedding; `false` = urutan keyakinan).
    async fn principles_scored(&self, subject: &str, situation: Option<&str>) -> Result<(Vec<PrincipleView>, bool)> {
        let all = self.store.list_principles(subject, Some(ReflectiveStatus::Active)).await?;
        let mut ranked = false;
        let rel: Vec<f32> = match situation.filter(|s| !s.trim().is_empty()) {
            Some(s) if !all.is_empty() => {
                if let Ok(q) = self.embedder.embed_one(s).await
                    && let Ok(vs) = self
                        .embed_cached(&all.iter().map(|p| memory_core::text::principle_core(&p.statement).to_string()).collect::<Vec<_>>())
                        .await
                {
                    ranked = true;
                    vs.iter().map(|v| cosine(v, &q)).collect()
                } else {
                    all.iter().map(|p| p.confidence).collect()
                }
            }
            _ => all.iter().map(|p| p.confidence).collect(),
        };
        let mut out = Vec::new();
        for (p, r) in all.into_iter().zip(rel) {
            let ids: Vec<String> = p.evidence.iter().map(|e| e.episode_id.clone()).collect();
            let evidence = self.store.episodes_by_ids(&ids).await?.iter().map(EpisodeRef::from).collect();
            out.push(PrincipleView { principle: p, evidence, relevance: r });
        }
        // Seri (tanpa situasi semua prinsip vault ber-confidence 1): yang didukung lebih banyak
        // episode lebih dulu. Dulu seri jatuh ke urutan ID dari store, alias acak.
        out.sort_by(|a, b| b.relevance.total_cmp(&a.relevance).then_with(|| b.principle.evidence.len().cmp(&a.principle.evidence.len())));
        Ok((out, ranked))
    }

    /// System prompt persona: gaya tutur + prinsip + memori relevan + guardrail.
    pub async fn persona_context(&self, subject: &str, question: &str, as_of: Option<&str>) -> Result<PersonaContext> {
        let subj = self.store.get_subject(subject).await?;
        let name = subj.as_ref().map(|s| s.name.clone()).unwrap_or_else(|| subject.to_string());
        let reference = as_of.map(str::to_string).unwrap_or_else(|| memory_core::time::today_iso());
        let age =
            subj.as_ref().and_then(|s| chrono::NaiveDate::parse_from_str(&reference, "%Y-%m-%d").ok().and_then(|d| s.anchors.age_at(d)));
        let recall = self.recall(&RecallQuery { as_of: as_of.map(str::to_string), ..RecallQuery::new(subject, question) }).await?;
        let voice = self.store.get_voice_profile(subject).await?.unwrap_or_default();
        let mut p = format!("Kamu berbicara sebagai {name}");
        match (as_of, age) {
            (Some(d), Some(a)) => p.push_str(&format!(", versi dirinya pada {d} (umur {a})")),
            (Some(d), None) => p.push_str(&format!(", versi dirinya pada {d}")),
            (None, Some(a)) => p.push_str(&format!(" (umur {a})")),
            _ => {}
        }
        p.push_str(". Gunakan sudut pandang orang pertama.\n");
        if !voice.style.is_empty() {
            p.push_str(&format!("Gaya bertutur: {}\n", voice.style));
        }
        if !voice.idioms.is_empty() {
            let id: Vec<String> = voice.idioms.iter().take(8).map(|(k, _)| format!("\"{k}\"")).collect();
            p.push_str(&format!("Ungkapan khas (pakai secukupnya, jangan dipaksakan): {}\n", id.join(", ")));
        }
        if !voice.language_mix.is_empty() {
            let mix: Vec<String> = voice.language_mix.iter().map(|(k, v)| format!("{k} {:.0}%", v * 100.0)).collect();
            p.push_str(&format!("Campuran bahasa: {}\n", mix.join(", ")));
        }
        p.push_str("\nATURAN:\n");
        p.push_str("1. Jawab HANYA berdasarkan MEMORI di bawah. Jangan mengarang peristiwa, pendapat, atau nama.\n");
        p.push_str("2. Bila memori tidak memuat jawabannya, katakan terus terang bahwa kamu tidak ingat atau tidak ada catatannya.\n");
        p.push_str("3. Bedakan yang dulu dan yang sekarang sesuai status fakta; jangan mencampur keduanya.\n");
        p.push_str("4. Fakta berstatus BERTENTANGAN disampaikan sebagai hal yang belum pasti.\n");
        if let Some(d) = as_of {
            p.push_str(&format!("5. Kamu TIDAK tahu apa pun yang terjadi setelah {d}.\n"));
        }
        p.push_str("6. Akhiri kalimat yang memakai memori dengan sitasi [ep:ID].\n\nMEMORI:\n");
        p.push_str(if recall.found { &recall.context } else { "(tidak ada memori yang relevan)" });
        Ok(PersonaContext { system_prompt: p, age_at_reference: age, found: recall.found, recall })
    }

    /// Konteks terpadu untuk satu proyek/workspace ditambah standar kerja & prinsip subjek
    /// lintas AI tool (Claude Code, Antigravity, Cursor, Gemini CLI).
    pub async fn project_context(&self, subject: &str, project: &str, task: Option<&str>) -> Result<ProjectContext> {
        self.project_context_with(subject, project, task, &ToolOpts::default()).await
    }

    pub async fn project_context_with(&self, subject: &str, project: &str, task: Option<&str>, opts: &ToolOpts) -> Result<ProjectContext> {
        let proj = project.trim();
        let task = task.map(str::trim).filter(|t| !t.is_empty());
        let explicit_budget = opts.budget_tokens.is_some();
        let budget_tokens = opts.budget_tokens.unwrap_or(self.cfg.retrieval.tool_budget_tokens).clamp(200, 50_000);
        let project_names = self.store.project_names(subject, proj).await?;
        let query_str = match task {
            Some(t) => format!("{proj} {t}"),
            None => format!("{proj} arsitektur tech stack konvensi keputusan aturan bug"),
        };
        let rq = RecallQuery {
            subject: subject.to_string(),
            query: query_str,
            project: Some(proj.to_string()),
            limit: Some(15),
            ..Default::default()
        };
        let now = chrono::Local::now();
        let today = now.format("%Y-%m-%d").to_string();
        let ic = &self.cfg.inject;
        let rules_since = (now - chrono::Duration::days(i64::from(ic.decisions_window_days))).format("%Y-%m-%d").to_string();

        // Jalankan pencarian recall, entitas proyek, kolam episode (terbaru, keputusan, sering
        // dirujuk), prinsip, pelajaran, sesi, dan metadata secara paralel.
        let ep_fut = async {
            Ok::<_, crate::RetrieveError>(
                self.store
                    .list_episodes(
                        subject,
                        &EpisodeFilter {
                            status: Some(EpisodeStatus::Active),
                            project: Some(proj.to_string()),
                            projects: project_names.clone(),
                            limit: 30,
                            newest_first: true,
                            ..Default::default()
                        },
                    )
                    .await?,
            )
        };
        let rules_fut = async { Ok::<_, crate::RetrieveError>(self.store.rule_episodes(subject, &project_names, &rules_since, 20).await?) };
        let freq_fut = async { Ok::<_, crate::RetrieveError>(self.store.frequent_episodes(subject, &project_names, 10).await?) };
        let lessons_fut =
            async { Ok::<_, crate::RetrieveError>(self.store.list_lessons(subject, &project_names, Some("active"), 16).await?) };
        let sessions_fut = async { Ok::<_, crate::RetrieveError>(self.store.list_sessions(subject, &project_names, 5).await?) };
        let metas_fut = async { Ok::<_, crate::RetrieveError>(self.store.list_project_meta(subject).await?) };
        let rows_fut = async { Ok::<_, crate::RetrieveError>(self.store.episode_link_rows(subject).await?) };
        let (recall, entity, ep_list, rule_eps, freq_eps, principles, mut lessons, sessions, metas, link_rows) = tokio::try_join!(
            self.recall(&rq),
            self.find_entity(subject, proj),
            ep_fut,
            rules_fut,
            freq_fut,
            self.relevant_principles(subject, task.unwrap_or(proj), 5),
            lessons_fut,
            sessions_fut,
            metas_fut,
            rows_fut,
        )?;

        let matches_proj_name = |name: &str| -> bool {
            memory_core::project::same_project(name, proj) || project_names.iter().any(|n| memory_core::project::same_project(name, n))
        };
        let text_mentions_proj = |text: &str| -> bool {
            let nt = memory_core::text::normalize(text);
            project_names.iter().any(|n| {
                let nn = memory_core::text::normalize(n);
                nn.chars().count() >= 3 && nt.contains(&nn)
            })
        };
        // Episode milik proyek ini: proyeknya cocok, atau tanpa proyek tetapi menyebut proyek ini.
        let belongs = |ep: &Episode| -> bool {
            match ep.project.as_deref() {
                Some(ep_proj) => matches_proj_name(ep_proj),
                None => {
                    entity.as_ref().is_some_and(|ent| ep.entity_ids.contains(&ent.id))
                        || text_mentions_proj(&ep.text)
                        || text_mentions_proj(&ep.title)
                }
            }
        };

        // `own`: episode proyek ini (sumber keputusan, bukti fakta, berkas basi).
        // `mentions`: episode proyek LAIN yang menyebut entitas proyek ini; hanya sebagai
        // rujukan di indeks, keputusannya tidak ikut (dulu keputusan VOLTUNES bocor ke ENGRAM).
        let mut own: Vec<Episode> = Vec::new();
        let push_own = |own: &mut Vec<Episode>, ep: &Episode| {
            if !own.iter().any(|x| x.id == ep.id) {
                own.push(ep.clone());
            }
        };
        for ep in ep_list.iter().chain(rule_eps.iter()).chain(freq_eps.iter()) {
            push_own(&mut own, ep);
        }
        let mut mentions: Vec<Episode> = Vec::new();
        if let Some(ent) = &entity {
            for ep in self.store.episodes_mentioning_recent(&ent.id, 20).await? {
                if own.iter().any(|x| x.id == ep.id) {
                    continue;
                }
                if belongs(&ep) {
                    own.push(ep);
                } else {
                    mentions.push(ep);
                }
            }
        }
        let recall_order: Vec<String> = recall.episodes.iter().map(|h| h.id.clone()).collect();
        let missing: Vec<String> = recall_order.iter().filter(|id| !own.iter().any(|x| &x.id == *id)).cloned().collect();
        for ep in self.store.episodes_by_ids(&missing).await? {
            if belongs(&ep) {
                push_own(&mut own, &ep);
            }
        }
        own.sort_by(|a, b| b.created_at.cmp(&a.created_at).then_with(|| a.id.cmp(&b.id)));

        let proj_ep_ids: HashSet<String> = own.iter().map(|e| e.id.clone()).collect();
        let mut raw_current: Vec<FactView> = Vec::new();
        let mut history_facts: Vec<FactView> = Vec::new();
        if let Some(ent) = &entity
            && let Ok(Some(w)) = self.who_is_id(subject, &ent.id).await
        {
            raw_current = w.current_facts;
            history_facts = w.history;
        }
        for fv in &recall.facts {
            // Hanya masukkan fakta dari recall bila entitasnya adalah proyek ini, pernyataannya menyebut proyek ini,
            // atau bukti episodenya berasal dari proyek ini.
            let from_proj_ep = fv.evidence.iter().any(|eid| proj_ep_ids.contains(eid));
            let is_proj_entity =
                entity.as_ref().is_some_and(|ent| fv.entity.eq_ignore_ascii_case(&ent.name)) || matches_proj_name(&fv.entity);
            if !from_proj_ep && !is_proj_entity && !text_mentions_proj(&fv.statement) {
                continue;
            }
            if fv.current {
                if !raw_current.iter().any(|x| x.id == fv.id) {
                    raw_current.push(fv.clone());
                }
            } else if !history_facts.iter().any(|x| x.id == fv.id) {
                history_facts.push(fv.clone());
            }
        }
        let is_actor =
            |f: &FactView| entity.as_ref().is_some_and(|ent| f.entity.eq_ignore_ascii_case(&ent.name)) || matches_proj_name(&f.entity);
        let (actor_facts, object_facts) = arrange_project_facts(raw_current, is_actor, &today);
        let mut current_facts: Vec<FactView> = actor_facts.iter().chain(object_facts.iter()).cloned().collect();
        current_facts.truncate(40);
        history_facts.truncate(20);

        // Keputusan hanya dari episode proyek ini, terbaru dulu; dengan `task`, yang paling
        // mirip tugas dulu (urut stabil: seri tetap terbaru dulu).
        // Diagnosis ("Mengidentifikasi bahwa ...") dan usulan bukan keputusan; keputusan yang hampir
        // sama (masalah 38 GB pernah muncul 4x dengan redaksi berbeda) cukup sekali, yang terbaru.
        let mut by_date: Vec<&Episode> = own.iter().collect();
        by_date.sort_by_key(|e| std::cmp::Reverse(episode_day(e)));
        let mut dated: Vec<DatedDecision> = Vec::new();
        for ep in by_date {
            for d in ep.decisions.iter().filter(|d| !d.is_diagnosis() && !d.is_proposal()) {
                if dated.iter().any(|x| near_duplicate_decision(&x.decision, d)) {
                    continue;
                }
                dated.push(DatedDecision { decision: d.clone(), episode: ep.id.clone(), date: episode_day(ep) });
            }
        }
        if let Some(t) = task {
            let score = |d: &DatedDecision| {
                memory_core::text::semantic_text_similarity(t, &format!("{} {}", d.decision.situation, d.decision.action))
            };
            dated.sort_by(|a, b| score(b).total_cmp(&score(a)));
        }
        dated.truncate(15);
        // Relevansi tugas hanya menentukan 15 keputusan yang dipilih; tampilannya tetap terbaru
        // dulu sesuai judul bagian (dulu urutannya 12-09, 11-09, 11-02, 12-10, 12-05).
        dated.sort_by(|a, b| b.date.cmp(&a.date));
        let decisions: Vec<Decision> = dated.iter().map(|d| d.decision.clone()).collect();

        // Bila ada `task`, prioritaskan pelajaran (`lessons`) yang paling relevan secara semantik dengan tugas.
        if let Some(t) = task {
            lessons.sort_by(|a, b| {
                let sa =
                    (a.occurrences as f32 * 0.25) + memory_core::text::semantic_text_similarity(t, &format!("{} {}", a.title, a.detail));
                let sb =
                    (b.occurrences as f32 * 0.25) + memory_core::text::semantic_text_similarity(t, &format!("{} {}", b.title, b.detail));
                sb.total_cmp(&sa)
            });
        }
        lessons.truncate(12);

        // Indeks episode berkeranjang: terbaru (atau paling relevan dengan `task`), keputusan &
        // aturan dalam jendela waktu, dan yang sering dirujuk; plus sedikit rujukan proyek lain.
        let recent_pool: Vec<Episode> = match task {
            Some(_) => {
                let mut v: Vec<Episode> = recall_order.iter().filter_map(|id| own.iter().find(|e| &e.id == id).cloned()).collect();
                v.extend(own.iter().filter(|e| !recall_order.contains(&e.id)).cloned());
                v
            }
            None => own.clone(),
        };
        let quotas = crate::Quotas::split(PC_INDEX_EPISODES, ic.decisions_pct, ic.frequent_pct);
        let picked = crate::pick_index(&recent_pool, &rule_eps, &freq_eps, quotas);
        mentions.truncate(PC_MENTION_EPISODES);
        let episodes: Vec<EpisodeRef> = picked.all().chain(mentions.iter()).map(EpisodeRef::from).collect();

        let meta = metas
            .iter()
            .find(|m| memory_core::project::project_key(&m.project) == memory_core::project::project_key(proj))
            .or_else(|| metas.iter().find(|m| matches_proj_name(&m.project)))
            .cloned();
        let mut related: Vec<String> = meta.as_ref().map(|m| m.links.clone()).unwrap_or_default();
        let canon_name = meta.as_ref().map(|m| m.project.as_str()).unwrap_or(proj);
        for b in memory_store::Store::project_backlinks(&metas, canon_name) {
            if !related.iter().any(|r| memory_core::project::same_project(r, &b)) {
                related.push(b);
            }
        }
        // Tetangga dari graf: tautan `[[...]]` di episode (dua arah) dan sebutan entitas proyek.
        // Entitas yang diambil hanya milik episode proyek ini + entitas proyek ini sendiri (murah).
        let mut related_auto: Vec<String> = Vec::new();
        {
            let mut ids: Vec<String> = link_rows
                .iter()
                .filter(|r| r.project.as_deref().is_some_and(matches_proj_name))
                .flat_map(|r| r.entity_ids.iter().cloned())
                .collect::<HashSet<_>>()
                .into_iter()
                .collect();
            if let Some(e) = &entity {
                ids.push(e.id.clone());
            }
            let ents: Vec<Entity> = self.store.entities_by_ids(&ids).await?.into_iter().filter(|e| e.kind == EntityKind::Project).collect();
            let gopts = crate::GraphOpts {
                project: Some(canon_name.to_string()),
                depth: 1,
                include_tags: false,
                include_entities: false,
                ..Default::default()
            };
            let g = crate::build_project_graph(&metas, &link_rows, &ents, &gopts);
            for (n, kind) in crate::graph_neighbors(&g, canon_name) {
                if related.iter().chain(related_auto.iter()).any(|r| memory_core::project::same_project(r, &n)) {
                    continue;
                }
                if kind == "link" {
                    related.push(n);
                } else if related_auto.len() < 5 {
                    related_auto.push(n);
                }
            }
        }
        let found = meta.is_some()
            || entity.is_some()
            || !current_facts.is_empty()
            || !decisions.is_empty()
            || !episodes.is_empty()
            || !principles.is_empty()
            || !lessons.is_empty();

        // Grup proyek (tag bersama, mis. `#VOLTUNES`): sertakan gambaran seluruh repo saudaranya.
        let group = if opts.skip_group {
            None
        } else {
            let cwds: Vec<String> = sessions.iter().filter_map(|s| s.cwd.clone()).collect();
            let own_ids: HashSet<String> = lessons.iter().map(|l| l.id.clone()).collect();
            self.group_context(subject, meta.as_ref().map(|m| m.project.as_str()).unwrap_or(proj), &metas, &cwds, &own_ids, task)
                .await?
                .filter(|g| g.has_data() || !g.lessons.is_empty() || !g.episodes.is_empty())
        };
        let own_found = found;
        let found = found || group.as_ref().is_some_and(|g| g.has_data());
        // Anggaran: bagian proyek sendiri dulu, lalu grup. Tanpa `budget` eksplisit grup mendapat
        // tambahan `group_budget_tokens`; dengan `budget` eksplisit grup memakai ~40% darinya.
        let (own_budget, total_budget) = match &group {
            None => (budget_tokens, budget_tokens),
            Some(_) if explicit_budget => (budget_tokens * 3 / 5, budget_tokens),
            Some(_) => (budget_tokens, (budget_tokens + self.cfg.retrieval.group_budget_tokens).min(50_000)),
        };
        let limit = std::cell::Cell::new(own_budget);

        // Deteksi metadata Git & berkas yang sudah dihapus/dipindah di disk (bila akar repo lokal diketahui dari sesi).
        let repo_root = sessions
            .iter()
            .filter_map(|s| s.cwd.as_deref())
            .find_map(|c| memory_core::project::detect_project(std::path::Path::new(c)))
            .filter(|p| matches_proj_name(&p.name))
            .map(|p| p.root);
        let git_info = repo_root.as_deref().and_then(memory_core::project::detect_git_info);
        let repo =
            meta.as_ref().and_then(|m| m.repo.clone()).or_else(|| repo_root.as_deref().and_then(memory_core::project::detect_git_remote));
        let stale_files = match &repo_root {
            Some(root) => {
                let mut touched: Vec<String> = Vec::new();
                for ep in picked.all() {
                    for f in ep.files_modified.iter().chain(ep.files_read.iter()) {
                        if !touched.contains(f) {
                            touched.push(f.clone());
                        }
                    }
                }
                memory_core::project::check_stale_files(root, &touched)
            }
            None => vec![],
        };

        let mut ctx = String::new();
        let mut refs = ContextRefs { entity_id: entity.as_ref().map(|e| e.id.clone()), ..Default::default() };
        let push = |line: &str, out: &mut String| -> bool {
            if crate::approx_tokens(out) + crate::approx_tokens(line) > limit.get() {
                return false;
            }
            out.push_str(line);
            out.push('\n');
            true
        };
        push(&format!("# Konteks Proyek & Memori Kerja: {proj}"), &mut ctx);
        if let Some(ent) = &entity {
            let mut l = format!("Entitas: {} ({})", ent.name, ent.kind.label_id());
            let aliases: Vec<&str> =
                ent.aliases.iter().map(String::as_str).filter(|a| memory_core::project::is_project_like_alias(a)).collect();
            if !aliases.is_empty() {
                l.push_str(&format!(" | alias: {}", aliases.join(", ")));
            }
            if let Some(g) = &git_info
                && (g.branch.is_some() || g.commit.is_some())
            {
                let br = g.branch.as_deref().unwrap_or("detached");
                let cm = g.commit.as_deref().unwrap_or("-");
                l.push_str(&format!(" | git: {br}@{cm}"));
            }
            if !ent.description.is_empty() {
                l.push_str(&format!("\n{}", truncate_chars(&ent.description, 300)));
            }
            push(&l, &mut ctx);
        } else if let Some(g) = &git_info
            && (g.branch.is_some() || g.commit.is_some())
        {
            let br = g.branch.as_deref().unwrap_or("detached");
            let cm = g.commit.as_deref().unwrap_or("-");
            push(&format!("Git: {br}@{cm}"), &mut ctx);
        }
        if let Some(r) = &repo {
            let short = memory_core::project::repo_short_name(r);
            let l = if short == *r { format!("Repositori: {r}") } else { format!("Repositori: {short} ({r})") };
            push(&l, &mut ctx);
        }
        if let Some(m) = meta.as_ref().filter(|m| !m.tags.is_empty()) {
            push(&format!("Grup/tag: {}", m.tags.iter().map(|t| format!("#{t}")).collect::<Vec<_>>().join(" ")), &mut ctx);
        }
        if !related.is_empty() {
            push(&format!("Proyek terkait: {}", related.iter().map(|r| format!("[[{r}]]")).collect::<Vec<_>>().join(", ")), &mut ctx);
        }
        if !related_auto.is_empty() {
            push(
                &format!("Proyek yang saling menyebut: {}", related_auto.iter().map(|r| format!("[[{r}]]")).collect::<Vec<_>>().join(", ")),
                &mut ctx,
            );
        }
        if let Some(m) = meta.as_ref().filter(|m| !m.notes.trim().is_empty()) {
            push(&format!("Catatan proyek dari pengguna: {}", truncate_chars(m.notes.trim(), 600)), &mut ctx);
        }
        if !stale_files.is_empty() {
            let listed: Vec<&str> = stale_files.iter().take(6).map(String::as_str).collect();
            push(&format!("Catatan: berkas di memori lama yang sudah tidak ada di disk: {}", listed.join(", ")), &mut ctx);
        }
        // Status terkini: versi, working tree, dan sesi terakhir + langkah berikutnya. Tanpa ini agent
        // harus merakitnya sendiri dari git log dan recall di setiap awal sesi.
        {
            let mut lines: Vec<String> = Vec::new();
            let mut head: Vec<String> = Vec::new();
            if let Some(v) = repo_root.as_deref().and_then(memory_core::project::detect_manifest_version) {
                head.push(format!("versi manifest {v}"));
            }
            if let Some(n) = repo_root.as_deref().and_then(memory_core::project::git_dirty_count) {
                head.push(if n == 0 { "working tree bersih".to_string() } else { format!("{n} berkas belum di-commit") });
            }
            if !head.is_empty() {
                lines.push(format!("- {}", head.join(" | ")));
            }
            let newest_summary =
                own.iter().filter(|e| e.obs_type.as_deref() == Some("session_summary")).max_by(|a, b| a.created_at.cmp(&b.created_at));
            if let Some(e) = newest_summary {
                let next = e.text.lines().find_map(|l| l.strip_prefix("Langkah berikut:")).map(str::trim).filter(|t| !t.is_empty());
                lines.push(format!(
                    "- Sesi terakhir [{}]: {} ep:{}",
                    memory_core::time::local_day(&e.created_at),
                    truncate_chars(&e.title, 120),
                    e.id
                ));
                if let Some(n) = next {
                    lines.push(format!("- Langkah berikutnya (dari sesi itu): {}", truncate_chars(n, 300)));
                }
            }
            if let Some(e) = own.iter().max_by(|a, b| a.created_at.cmp(&b.created_at))
                && newest_summary.is_none_or(|s| s.id != e.id && s.created_at < e.created_at)
            {
                lines.push(format!(
                    "- Catatan terbaru [{}]: {} ep:{}",
                    memory_core::time::local_day(&e.created_at),
                    truncate_chars(&e.title, 120),
                    e.id
                ));
            }
            if !lines.is_empty() {
                push("\n## Status terkini", &mut ctx);
                for l in lines {
                    if !push(&l, &mut ctx) {
                        break;
                    }
                }
            }
        }
        // Jatah per bagian: tanpa batas, bagian awal (pelajaran, fakta, keputusan) menghabiskan anggaran
        // dan indeks sesi + prinsip tidak pernah tampil. Sisa yang tidak terpakai mengalir ke bagian berikutnya.
        let section_end = |share_pct: usize, ctx: &String| crate::approx_tokens(ctx) + own_budget * share_pct / 100;
        if !lessons.is_empty() {
            let cap = section_end(20, &ctx);
            push("\n## Konvensi & jebakan proyek (berulang; koreksi: curate_lesson(id))", &mut ctx);
            for l in dedup_lessons(lessons.iter()) {
                let line = lesson_line(l);
                if crate::approx_tokens(&ctx) + crate::approx_tokens(&line) > cap || !push(&line, &mut ctx) {
                    break;
                }
                refs.lessons.push(l.id.clone());
            }
        }
        let fact_line = |f: &FactView| {
            let cite = f.evidence.first().map(|e| format!(" [ep:{e}]")).unwrap_or_default();
            format!(
                "- [{}] {} f:{}{cite}{}",
                if f.category.is_empty() { "umum" } else { &f.category },
                f.statement,
                f.id,
                freshness_note(f, &today)
            )
        };
        let shown_actor: Vec<&FactView> = actor_facts.iter().filter(|f| !crate::is_event_fact(&f.category)).take(25).collect();
        let shown_object: Vec<&FactView> = object_facts.iter().filter(|f| !crate::is_event_fact(&f.category)).collect();
        if !shown_actor.is_empty() || !shown_object.is_empty() {
            let cap = section_end(25, &ctx);
            let fits = |line: &str, ctx: &String| crate::approx_tokens(ctx) + crate::approx_tokens(line) <= cap;
            push("\n## Fakta & arsitektur aktif (berlaku sekarang; salah/usang: feedback(id, verdict))", &mut ctx);
            for f in &shown_actor {
                let line = fact_line(f);
                if !fits(&line, &ctx) || !push(&line, &mut ctx) {
                    break;
                }
                refs.facts.push(f.id.clone());
            }
            if !shown_object.is_empty() && fits("### Disebut oleh entitas/proyek lain", &ctx) {
                push("### Disebut oleh entitas/proyek lain", &mut ctx);
                for f in &shown_object {
                    let line = fact_line(f);
                    if !fits(&line, &ctx) || !push(&line, &mut ctx) {
                        break;
                    }
                    refs.facts.push(f.id.clone());
                }
            }
        }
        if !principles.is_empty() {
            push("\n## Prinsip kerja subjek (relevan dengan proyek/tugas ini)", &mut ctx);
            for p in &principles {
                if !push(&format!("- {}", p.principle.statement), &mut ctx) {
                    break;
                }
                refs.principles.push(p.principle.id.clone());
            }
        }
        if !episodes.is_empty() {
            push("\n## Indeks sesi & riwayat (ambil detail: get_episodes(ids=[...]))", &mut ctx);
            let recent_title = if task.is_some() { "### Paling relevan & terbaru" } else { "### Terbaru" };
            let sections: [(&str, &[Episode], bool); 4] = [
                (recent_title, &picked.recent, false),
                ("### Keputusan & aturan", &picked.decisions, false),
                ("### Sering dirujuk", &picked.frequent, false),
                ("### Disebut di proyek lain", &mentions, true),
            ];
            'sections: for (title, eps, label_project) in sections {
                if eps.is_empty() {
                    continue;
                }
                if !push(title, &mut ctx) {
                    break;
                }
                for ep in eps {
                    let r = EpisodeRef::from(ep);
                    let date = r.date.as_str();
                    let proj_label = if label_project { ep.project.as_deref() } else { None };
                    if !push(&crate::index_line(&r.id, date, r.obs_type.as_deref(), proj_label, &r.title, r.approx_tokens), &mut ctx) {
                        break 'sections;
                    }
                    refs.episodes.push(r.id);
                }
            }
        }
        if !dated.is_empty() {
            push("\n## Keputusan teknis (terbaru dulu; detail: get_episodes)", &mut ctx);
            for d in &dated {
                let x = &d.decision;
                let reason = x
                    .reason
                    .as_deref()
                    .filter(|r| !r.is_empty())
                    .map(|r| format!(" (alasan: {})", truncate_chars(r, 160)))
                    .unwrap_or_default();
                let line = format!(
                    "- [{}] {} -> {}{} ep:{}",
                    d.date,
                    truncate_chars(&x.situation, 200),
                    truncate_chars(&x.action, 240),
                    reason,
                    d.episode
                );
                if !push(&line, &mut ctx) {
                    break;
                }
            }
        }
        if !history_facts.is_empty() {
            push("\n## Riwayat fakta lama (sudah digantikan)", &mut ctx);
            for f in history_facts.iter().take(8) {
                if !push(
                    &format!("- {} ({}–{})", f.statement, f.valid_from.as_deref().unwrap_or("?"), f.valid_to.as_deref().unwrap_or("?")),
                    &mut ctx,
                ) {
                    break;
                }
            }
        }
        if !own_found {
            push(
                if group.is_some() {
                    "\n(Belum ada catatan memori khusus proyek ini; lihat konteks grupnya di bawah.)"
                } else {
                    "\n(Belum ada catatan memori untuk proyek ini.)"
                },
                &mut ctx,
            );
        }
        if let Some(g) = &group {
            limit.set(total_budget);
            crate::render_group(g, proj, task, &mut |l: &str| push(l, &mut ctx));
        }

        Ok(ProjectContext {
            project: proj.to_string(),
            found,
            entity,
            current_facts,
            history_facts,
            decisions,
            principles,
            episodes,
            lessons,
            meta,
            repo,
            related,
            related_auto,
            group,
            context: strip_empty_headings(&ctx),
            refs,
        })
    }

    /// Jawab pertanyaan memakai memori (mode biasa atau persona).
    pub async fn ask(&self, subject: &str, question: &str, persona: bool, as_of: Option<&str>) -> Result<Answer> {
        let (system, recall) = if persona {
            let pc = self.persona_context(subject, question, as_of).await?;
            (pc.system_prompt, pc.recall)
        } else {
            let r = self.recall(&RecallQuery { as_of: as_of.map(str::to_string), ..RecallQuery::new(subject, question) }).await?;
            let sys = format!(
                "Kamu asisten memori AI terpadu (mencakup pengetahuan proyek koding/engineering, pekerjaan profesional, dan arsip personal). Jawab dalam bahasa Indonesia HANYA dari MEMORI berikut, bedakan fakta yang masih berlaku dan riwayat, dan cantumkan sitasi [ep:ID]. Bila tidak ada, katakan tidak ada catatan.\n\nMEMORI:\n{}",
                r.context
            );
            (sys, r)
        };
        if !recall.found {
            return Ok(Answer {
                answer: recall.note.clone().unwrap_or_else(|| "Tidak ada catatan.".into()),
                found: false,
                citations: vec![],
                context: recall.context,
            });
        }
        let raw = self
            .llm
            .chat(ChatRequest {
                role: ModelRole::Extract,
                messages: vec![Message::system(system), Message::user(question)],
                json_schema: None,
                temperature: Some(0.3),
                max_tokens: Some(1200),
                task: "ask".into(),
            })
            .await?;
        let answer = match raw.rfind("</think>") {
            Some(i) => raw[i + 8..].trim().to_string(),
            None => raw.trim().to_string(),
        };
        let known: HashSet<&str> = recall
            .episodes
            .iter()
            .map(|e| e.id.as_str())
            .chain(recall.facts.iter().flat_map(|f| f.evidence.iter().map(String::as_str)))
            .collect();
        let cites = citations(&answer).into_iter().filter(|c| known.contains(c.as_str())).collect();
        Ok(Answer { answer, found: true, citations: cites, context: truncate_chars(&recall.context, 20_000) })
    }
}

#[cfg(test)]
mod principle_filter_tests {
    use super::*;

    fn lesson(id: &str, title: &str, detail: &str, when: &str) -> Lesson {
        serde_json::from_value(
            serde_json::json!({"id": id, "subject": "s", "kind": "pitfall", "title": title, "detail": detail, "applicability": when}),
        )
        .unwrap()
    }

    #[test]
    fn lesson_line_adds_rule_and_trigger_and_dedups_near_twins() {
        let l = lesson(
            "a",
            "Kompleksitas Repointing Entitas",
            "Saat merge entitas, alihkan semua fakta dan episode ke target akhir sebelum membandingkan. Detail lain.",
            "merge_entities",
        );
        let line = lesson_line(&l);
        assert!(line.contains(": Saat merge entitas, alihkan semua fakta"), "{line}");
        assert!(line.contains("(saat: merge_entities)") && line.ends_with("ls:a") && !line.contains("Detail lain"), "{line}");
        // Detail yang hanya mengulang judul tidak ditambahkan.
        let same = lesson("b", "Pakai rustfmt per berkas", "Pakai rustfmt per berkas.", "");
        assert_eq!(lesson_line(&same), "- [jebakan] Pakai rustfmt per berkas ls:b");
        let disk1 = lesson("d1", "Pastikan ruang disk cukup sebelum build ENGRAM", "", "");
        let disk2 = lesson("d2", "Cek ruang disk sebelum build tes besar (kompilasi SurrealDB)", "", "");
        let fmt = lesson("f", "Pakai rustfmt --config-path rustfmt.toml per berkas", "", "");
        let kept: Vec<&str> = dedup_lessons([&disk1, &fmt, &disk2]).iter().map(|l| l.id.as_str()).collect();
        assert_eq!(kept, vec!["d1", "f"]);
    }

    #[test]
    fn empty_headings_are_stripped() {
        let t = "# Judul\nEntitas: X\n\n## Fakta\n- a\n\n## Prinsip kerja\n\n## Indeks\n### Terbaru\n";
        assert_eq!(strip_empty_headings(t), "# Judul\nEntitas: X\n\n## Fakta\n- a\n\n");
        let t = "## Indeks\n### Terbaru\n- ep:1\n### Sering\n";
        assert_eq!(strip_empty_headings(t), "## Indeks\n### Terbaru\n- ep:1\n");
    }

    #[test]
    fn principle_filter_needs_topic_or_strong_similarity_and_stays_near_top() {
        let q = "kenapa output recall MCP membengkak";
        // Kasus nyata: prinsip "visualisasi medis" berskor 0,478 untuk query ENGRAM tanpa satu token pun yang sama.
        let medis = "Dalam pengembangan visualisasi medis, ia memisahkan logika pemrosesan gambar";
        let mcp = "Dalam pengembangan server MCP, ia membatasi ukuran output tool";
        assert_eq!(lexical_hits(q, medis), 0);
        assert!(lexical_hits(q, mcp) >= 2);
        let kept = filter_principle_scores(
            vec![("medis", 0.478, lexical_hits(q, medis)), ("mcp", 0.47, lexical_hits(q, mcp)), ("jauh", 0.46, 1)],
            0.45,
        );
        assert_eq!(kept.iter().map(|k| k.0).collect::<Vec<_>>(), vec!["mcp", "jauh"]);
        // Tanpa token sama tapi semantik sangat kuat tetap lolos; yang tertinggal jauh dari puncak dibuang.
        let kept = filter_principle_scores(vec![("kuat", 0.60, 0), ("tertinggal", 0.50, 3)], 0.45);
        assert_eq!(kept.iter().map(|k| k.0).collect::<Vec<_>>(), vec!["kuat"]);
        assert!(filter_principle_scores::<&str>(vec![("lemah", 0.30, 5)], 0.45).is_empty());
    }

    #[test]
    fn lesson_rule_keeps_code_dots_and_cuts_at_words() {
        let d = "Jika ekstraksi menyimpan basename, fungsi yang memanggil root.join(f) memberi peringatan palsu. Kalimat kedua.";
        assert_eq!(first_sentence(d), "Jika ekstraksi menyimpan basename, fungsi yang memanggil root.join(f) memberi peringatan palsu");
        let cut = truncate_words("satu dua tiga empat lima enam tujuh", 20);
        assert_eq!(cut, "satu dua tiga empat…");
    }

    #[test]
    fn principle_filter_uses_standout_over_all_principles() {
        // Sebaran nyata (bge-m3, 254 prinsip): situasi umum membuat semua prinsip tinggi dan rata.
        let mut flat: Vec<(&str, f32, usize)> = (0..40).map(|i| ("lain", 0.47 + (i % 8) as f32 * 0.01, 0)).collect();
        flat.push(("testutil", 0.59, 0));
        // Satu kata bersama ("memori") pada z ≈ 2,1 juga belum cukup.
        flat.push(("maps", 0.577, 1));
        assert!(filter_principle_scores(flat, 0.45).is_empty(), "tanpa prinsip yang menonjol, tidak ada yang lolos");
        // Kecocokan sejati menonjol jauh dari median walau kosinus absolutnya lebih rendah.
        let mut peaked: Vec<(&str, f32, usize)> = (0..40).map(|i| ("lain", 0.36 + (i % 8) as f32 * 0.01, 0)).collect();
        peaked.push(("mimalloc", 0.567, 0));
        let kept = filter_principle_scores(peaked, 0.45);
        assert_eq!(kept.iter().map(|k| k.0).collect::<Vec<_>>(), vec!["mimalloc"]);
    }

    #[test]
    fn semantic_standout_without_shared_words_needs_an_absolute_floor() {
        // Vault nyata 2026-12-11 (bge-m3): "menambah tombol export PDF di aplikasi desktop Tauri"
        // memunculkan prinsip "mengunci versi dependensi dalam kontainer Docker" pada kosinus
        // 0,455 (z 3,39 karena median situasi itu hanya 0,33), tanpa satu kata topik bersama.
        // Kecocokan sejati berada di kosinus ≥ 0,53 (mis. "skema database granular" untuk
        // query SQL: 0,553, z 3,26).
        let noise = |base: f32| (0..60).map(move |i| ("derau", base + (i % 9) as f32 * 0.01, 0usize));
        let mut v: Vec<(&str, f32, usize)> = noise(0.29).collect();
        v.push(("docker", 0.455, 0));
        assert!(filter_principle_scores(v, 0.45).is_empty());

        let mut v: Vec<(&str, f32, usize)> = noise(0.34).collect();
        v.push(("skema", 0.553, 0));
        assert_eq!(filter_principle_scores(v, 0.45).iter().map(|k| k.0).collect::<Vec<_>>(), vec!["skema"]);
    }

    #[test]
    fn dedup_drops_twin_principles_with_identical_evidence() {
        // Vault nyata: dua redaksi distilasi dari tiga episode yang sama lolos bersama untuk
        // "mengurutkan hasil timeline dari yang terbaru" (f05d5038 dan 16022dca).
        let view = |id: &str, statement: &str, rel: f32| PrincipleView {
            principle: serde_json::from_value(serde_json::json!({
                "id": id, "subject": "s", "statement": statement, "confidence": 1.0,
                "evidence": [{"episode_id": "e1", "quote": ""}, {"episode_id": "e2", "quote": ""}, {"episode_id": "e3", "quote": ""}],
            }))
            .unwrap(),
            evidence: vec![],
            relevance: rel,
        };
        let a = view(
            "f05d",
            "Dalam pengembangan sistem memori LLM, ia memprioritaskan integritas data dengan menerapkan mekanisme timestamp \
             (`updated_at`) dan jalur kurasi manual eksplisit untuk mencegah konflik sinkronisasi otomatis yang dapat menimpa hasil kurasi lokal.",
            0.565,
        );
        let b = view(
            "16022",
            "Dalam pengembangan sistem memori, ia memprioritaskan integritas data dengan memastikan setiap entitas memiliki metadata \
             waktu (`updated_at`) dan menyediakan jalur kurasi manual eksplisit untuk mencegah konflik sinkronisasi otomatis menimpa hasil intervensi pengguna.",
            0.547,
        );
        let kept: Vec<String> = dedup_principles([a, b], 10).into_iter().map(|v| v.principle.id).collect();
        assert_eq!(kept, vec!["f05d"]);
    }

    #[test]
    fn shared_words_never_lower_the_bar_below_the_noise_peak() {
        // Kasus nyata (vault 2026-12-11): "kenapa recall tetap mengembalikan found true ..."
        // memunculkan prinsip multi-tenant "mengembalikan error 'record not found'" pada z 2,63
        // dengan 2 kata kebetulan, padahal derau untuk query yang sama sampai z 2,49. Prinsip
        // yang memang relevan berada di z 3,3-4,3.
        let mut v: Vec<(&str, f32, usize)> = (0..60).map(|i| ("derau", 0.40 + (i % 11) as f32 * 0.01, 0)).collect();
        v.push(("kebetulan", 0.545, 2));
        v.push(("relevan", 0.57, 1));
        let z = standout_scorer(v.iter().map(|x| x.1).collect());
        assert!((2.5..2.75).contains(&z(0.545).unwrap()) && z(0.57).unwrap() > 3.2);
        let kept = filter_principle_scores(v, 0.45);
        assert_eq!(kept.iter().map(|k| k.0).collect::<Vec<_>>(), vec!["relevan"]);
    }

    #[test]
    fn absence_claims_get_a_check_note_sooner() {
        let fv = |statement: &str, from: &str| -> FactView {
            serde_json::from_value(serde_json::json!({
                "id": "f", "entity": "Engram", "statement": statement, "category": "arsitektur",
                "valid_from": from, "valid_to": null, "current": true, "observed_at": from,
                "status": "active", "confidence": 1.0, "time": "", "evidence": [], "superseded_by": null
            }))
            .unwrap()
        };
        let today = "2026-12-10";
        assert_eq!(
            freshness_note(&fv("Engram tidak memiliki jalur kurasi manual", "2026-11-30"), today),
            " (klaim ketiadaan, 10 hari; cek kode)"
        );
        assert_eq!(freshness_note(&fv("Engram tidak memiliki jalur kurasi manual", "2026-12-09"), today), "");
        assert_eq!(freshness_note(&fv("Engram memakai SurrealKV", "2026-11-30"), today), "");
        assert_eq!(freshness_note(&fv("Engram memakai SurrealKV", "2026-10-01"), today), " (belum dicek, 70 hari)");
    }

    #[test]
    fn common_principle_words_are_not_topic_matches() {
        // Kasus nyata: task "evaluasi kegunaan engram untuk agen AI" cocok dengan prinsip UI egui,
        // LIKE matching, dan Android WebView hanya lewat stem "guna" (kegunaan ~ penggunaan).
        let mut corpus: Vec<String> = (0..40)
            .map(|i| format!("Dalam pengembangan sistem modul{i}, ia membatasi penggunaan komponen berat demi stabilitas"))
            .collect();
        corpus.push("Dalam pengembangan UI, ia meninggalkan komponen bawaan dengan penggunaan egui Area".into());
        corpus.push("Dalam pengembangan memori agen AI, ia menolak fakta usang di konteks agen".into());
        let common = common_stems(corpus.iter().map(String::as_str));
        let task = "evaluasi kegunaan engram untuk agen AI";
        assert!(lexical_hits(task, &corpus[40]) > 0, "tanpa penyaring, 'guna' cocok");
        assert_eq!(rare_lexical_hits(task, &corpus[40], &common), 0);
        assert!(rare_lexical_hits(task, &corpus[41], &common) >= 1, "'agen' jarang: tetap dihitung");
    }
}

/// Keputusan beserta episode & tanggal asalnya (untuk urutan, sitasi, dan dedup).
struct DatedDecision {
    decision: Decision,
    episode: String,
    date: String,
}

/// Tanggal kejadian episode (ISO) untuk pengurutan: waktu cerita, lalu tanggal rekam, lalu dibuat.
fn episode_day(e: &Episode) -> String {
    e.time_start
        .clone()
        .filter(|d| d.len() >= 10)
        .or_else(|| (!e.observed_at.is_empty()).then(|| e.observed_at.chars().take(10).collect()))
        .unwrap_or_else(|| memory_core::time::local_day(&e.created_at))
}

/// Dua keputusan tentang masalah yang sama: token situasi (tanpa stopword) beririsan ≥ 50%.
fn near_duplicate_decision(a: &Decision, b: &Decision) -> bool {
    if a.situation == b.situation && a.action == b.action {
        return true;
    }
    let ta = memory_core::text::content_tokens(&a.situation);
    let tb = memory_core::text::content_tokens(&b.situation);
    let small = ta.len().min(tb.len());
    small >= 3 && ta.intersection(&tb).count() * 2 >= small
}

/// Fakta yang belum pernah dicek dan berumur lebih dari ini diberi catatan umur.
const UNVERIFIED_NOTE_DAYS: i64 = 30;
/// Klaim ketiadaan ("tidak memiliki X") lebih cepat usang: diberi catatan setelah sekian hari.
const ABSENCE_NOTE_DAYS: i64 = 3;

/// Catatan kesegaran fakta untuk agent: " (dicek 2026-12-10)" bila pernah dipastikan lewat
/// `feedback` useful; untuk klaim ketiadaan yang sudah beberapa hari " (klaim ketiadaan, 10 hari;
/// cek kode)" karena fitur yang dulu belum ada sering sudah ditambahkan tanpa ada yang menutup
/// faktanya (kasus "Engram tidak memiliki jalur kurasi manual" padahal curate.rs sudah ada);
/// " (belum dicek, 45 hari)" bila sudah lama tidak dikonfirmasi; kosong selain itu.
pub fn freshness_note(f: &FactView, today: &str) -> String {
    if let Some(v) = f.verified_at.as_deref().filter(|v| !v.is_empty()) {
        return format!(" (dicek {v})");
    }
    let parse = |s: &str| chrono::NaiveDate::parse_from_str(s.get(..10)?, "%Y-%m-%d").ok();
    let since = f.valid_from.as_deref().and_then(parse).or_else(|| parse(&f.observed_at));
    let Some(age) = since.zip(parse(today)).map(|(d, t)| (t - d).num_days()) else { return String::new() };
    if age >= ABSENCE_NOTE_DAYS && memory_core::text::is_absence_claim(&f.statement) {
        return format!(" (klaim ketiadaan, {age} hari; cek kode)");
    }
    if age > UNVERIFIED_NOTE_DAYS { format!(" (belum dicek, {age} hari)") } else { String::new() }
}
