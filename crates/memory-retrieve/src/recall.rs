//! Recall hybrid: vektor + BM25 + ekspansi graph entitas, difusi RRF,
//! filter temporal, lalu fakta/prinsip/disposisi yang relevan.

use std::collections::{HashMap, HashSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use memory_core::model::*;
use memory_core::text::{code_symbol_bonus, content_tokens, normalize, semantic_text_similarity, stem_word, tokens, truncate_chars};
use memory_llm::cosine;
use memory_store::VectorIndex;

use crate::{Result, Retriever};

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct RecallQuery {
    /// Diisi dari URL/argumen bila kosong.
    #[serde(default)]
    pub subject: String,
    pub query: String,
    /// Filter/prioritas proyek atau workspace tertentu (mis. "LLM-MEMORY").
    #[serde(default)]
    pub project: Option<String>,
    /// Jendela waktu ISO (YYYY-MM-DD), opsional.
    #[serde(default)]
    pub from: Option<String>,
    #[serde(default)]
    pub to: Option<String>,
    /// Lihat memori "per tanggal" ini (persona versi masa lalu).
    #[serde(default)]
    pub as_of: Option<String>,
    /// Batasi jenis: episode, fact, principle, disposition. Kosong = semua.
    #[serde(default)]
    pub kinds: Vec<String>,
    #[serde(default)]
    pub limit: Option<usize>,
    /// `index` (bawaan untuk agent: satu baris per hasil + biaya token) atau `full`.
    #[serde(default)]
    pub detail: Option<String>,
    /// Anggaran teks konteks (perkiraan token); bawaan `retrieval.context_budget_tokens`.
    #[serde(default)]
    pub budget: Option<usize>,
    /// Dengan `project`: jangan perluas cakupan ke repo lain di grup proyek yang sama
    /// (tag bersama, mis. `VOLTUNES`). Bawaan: repo saudara ikut, proyek sendiri tetap diutamakan.
    #[serde(default)]
    pub skip_group: bool,
}

impl RecallQuery {
    pub fn index_mode(&self) -> bool {
        self.detail.as_deref().is_some_and(|d| d.eq_ignore_ascii_case("index"))
    }
    pub fn new(subject: &str, query: &str) -> Self {
        Self { subject: subject.into(), query: query.into(), ..Default::default() }
    }
    fn wants(&self, kind: &str) -> bool {
        self.kinds.is_empty() || self.kinds.iter().any(|k| k == kind)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct EpisodeHit {
    pub id: String,
    pub title: String,
    pub summary: String,
    pub excerpt: String,
    pub time: String,
    pub time_start: Option<String>,
    /// Tanggal indeks ([`Episode::index_date`]): sama di semua tool.
    #[serde(default)]
    pub date: String,
    pub life_phase: Option<String>,
    #[serde(default)]
    pub project: Option<String>,
    #[serde(default)]
    pub obs_type: Option<String>,
    pub retell_count: u32,
    /// Perkiraan token bila episode ini diambil penuh dengan `get_episodes`.
    #[serde(default)]
    pub approx_tokens: usize,
    pub score: f32,
    /// Jalur yang menemukan: vector, fulltext, graph, project.
    pub via: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct FactView {
    pub id: String,
    pub entity: String,
    pub statement: String,
    pub category: String,
    pub valid_from: Option<String>,
    pub valid_to: Option<String>,
    /// Berlaku pada titik acuan (sekarang atau as_of).
    pub current: bool,
    /// Kapan terakhir dipastikan benar (`feedback` useful), bila pernah.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified_at: Option<String>,
    /// Tanggal fakta direkam (ISO), untuk menilai umur fakta yang belum pernah dicek.
    #[serde(default)]
    pub observed_at: String,
    pub status: FactStatus,
    pub confidence: f32,
    pub time: String,
    pub evidence: Vec<String>,
    pub superseded_by: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct RecallResult {
    pub found: bool,
    pub note: Option<String>,
    pub episodes: Vec<EpisodeHit>,
    pub facts: Vec<FactView>,
    pub principles: Vec<Principle>,
    pub dispositions: Vec<Disposition>,
    /// Konteks siap pakai untuk LLM, dengan sitasi [ep:ID].
    pub context: String,
}

fn rrf(lists: &[Vec<String>], k: f32) -> Vec<(String, f32)> {
    let mut scores: HashMap<String, f32> = HashMap::new();
    for list in lists {
        for (rank, id) in list.iter().enumerate() {
            *scores.entry(id.clone()).or_default() += 1.0 / (k + rank as f32 + 1.0);
        }
    }
    let mut v: Vec<(String, f32)> = scores.into_iter().collect();
    v.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    v
}

/// Rentang episode memotong jendela? Waktu tak diketahui = tidak ikut bila ada jendela.
pub fn episode_in_window(e: &Episode, from: Option<&str>, to: Option<&str>) -> bool {
    if from.is_none() && to.is_none() {
        return true;
    }
    let Some(start) = e.time_start.as_deref().or(e.time_end.as_deref()) else { return false };
    let end = if e.time_ongoing { None } else { e.time_end.as_deref().or(Some(start)) };
    let starts_ok = to.is_none_or(|t| start <= t);
    let ends_ok = match (end, from) {
        (Some(en), Some(f)) => en >= f,
        _ => true,
    };
    starts_ok && ends_ok
}

/// Query yang menanyakan hal terbaru ("sesi terakhir", "kemarin", "latest changes").
pub fn has_recency_intent(query: &str) -> bool {
    const WORDS: &[&str] = &[
        "terakhir",
        "terbaru",
        "kemarin",
        "barusan",
        "tadi",
        "baru-baru",
        "belakangan",
        "latest",
        "recent",
        "recently",
        "last",
        "yesterday",
    ];
    let n = normalize(query);
    n.split_whitespace().any(|w| WORDS.contains(&w)) || n.contains("hari ini") || n.contains("minggu ini") || n.contains("this week")
}

/// Tanggal episode untuk kebaruan: tanggal rekam, lalu tanggal dibuat (lokal).
fn episode_day_of(e: &Episode) -> String {
    if !e.observed_at.is_empty() { e.observed_at.chars().take(10).collect() } else { memory_core::time::local_day(&e.created_at) }
}

/// Pengali kebaruan: ×2 untuk hari ini, ~×1,5 seminggu lalu, mendekati ×1 sebulan lalu.
pub fn recency_boost(day: &str, reference: &str) -> f32 {
    let parse = |s: &str| chrono::NaiveDate::parse_from_str(s.get(..10)?, "%Y-%m-%d").ok();
    match (parse(day), parse(reference)) {
        (Some(d), Some(r)) => {
            let age = (r - d).num_days().max(0) as f32;
            1.0 + (-age / 10.0).exp()
        }
        _ => 1.0,
    }
}

pub fn fact_view(f: &Fact, entity_name: &str, reference: &str) -> FactView {
    FactView {
        id: f.id.clone(),
        entity: entity_name.to_string(),
        statement: f.statement(entity_name),
        category: f.category.clone(),
        valid_from: f.valid_from.clone(),
        valid_to: f.valid_to.clone(),
        // Fakta yang sudah punya `valid_to` tidak lagi "berlaku" pada hari berakhirnya: keadaan sesaat
        // (mis. bug yang diperbaiki di hari yang sama, valid_from = valid_to) tidak boleh tampil sebagai kini.
        current: f.status == FactStatus::Active
            && f.valid_from.as_deref().is_none_or(|v| v <= reference)
            && f.valid_to.as_deref().is_none_or(|t| t > reference),
        status: f.status,
        confidence: f.confidence,
        time: f.time.label(),
        evidence: f.evidence.iter().map(|e| e.episode_id.clone()).collect(),
        superseded_by: f.superseded_by.clone(),
        verified_at: f.verified_at.clone(),
        observed_at: f.observed_at.chars().take(10).collect(),
    }
}

/// Prinsip paling banyak per `recall`.
const MAX_PRINCIPLES: usize = 3;
/// Disposisi paling banyak per `recall`: satu subjek bisa punya ratusan, masing-masing
/// dengan kutipan bukti; tanpa batas, output `recall` pernah mencapai ~380 KB.
const MAX_DISPOSITIONS: usize = 3;
/// Porsi minimum token query (tanpa stopword) yang harus muncul di teks agar butir
/// reflektif (prinsip tanpa embedding, disposisi) dianggap relevan.
const LEXICAL_MIN_OVERLAP: f32 = 0.25;

/// Relevansi disposisi: label disebut utuh di query = 1.0, selain itu overlap leksikal.
fn disposition_score(query_toks: &HashSet<String>, normalized_query: &str, d: &Disposition) -> f32 {
    let label = normalize(&d.label);
    if !label.is_empty() && normalized_query.contains(&label) {
        return 1.0;
    }
    overlap(query_toks, &format!("{} {}", d.label, d.description))
}

/// Token query yang muncul di label/deskripsi disposisi.
fn disposition_hits(query_toks: &HashSet<String>, d: &Disposition) -> usize {
    let t: HashSet<String> = tokens(&format!("{} {}", d.label, d.description)).into_iter().collect();
    query_toks.iter().filter(|q| t.contains(*q)).count()
}

/// Query dengan ≥ 3 token topik butuh ≥ 2 token sama: satu kata bersama bukan topik yang sama
/// ("nama istri anak" cocok dengan sifat "presisi debugging ... nama berkas").
fn min_disposition_hits(query_tokens: usize) -> usize {
    if query_tokens >= 3 { 2 } else { 1 }
}

/// Episode di atas ukuran ini (perkiraan token penuh) dianggap rollup raksasa.
const GIANT_EPISODE_TOKENS: usize = 8_000;
/// Kecocokan topik minimum untuk fakta yang entitasnya subjek sendiri.
const SELF_FACT_MIN_TOPIC: f32 = 0.2;
/// Episode proyek lain (bukan grup) dalam recall berlingkup proyek harus berskor setidaknya
/// sebesar ini relatif terhadap episode proyek itu yang terbaik.
const FOREIGN_MIN_RELATIVE: f32 = 0.5;

/// Recall berlingkup proyek: buang episode proyek lain yang skornya jauh di bawah episode
/// proyek ini yang terbaik (dulu rollup VOLTUNES 38 ribu token masuk indeks query ENGRAM).
/// `hits` sudah urut skor menurun. Episode tanpa proyek dan episode grup tidak disentuh.
fn prune_foreign_hits(hits: &mut Vec<EpisodeHit>) {
    let own = |h: &EpisodeHit| h.via.iter().any(|v| v == "project" || v == "group");
    let Some(best_own) = hits.iter().find(|h| own(h)).map(|h| h.score) else { return };
    hits.retain(|h| own(h) || h.project.is_none() || h.score >= best_own * FOREIGN_MIN_RELATIVE);
}

/// Porsi kata topik query yang harus muncul di episode agar episode itu didukung secara
/// leksikal (satu dari dua kata, dua dari tiga, ...). Episode yang hanya ditemukan jalur
/// vektor tanpa kata bersama dulu tetap tampil untuk query tanpa jawaban ("resep rendang").
const TOPIC_MIN_OVERLAP: f32 = 0.5;
/// Fakta paling banyak per `recall` (termasuk riwayat kategori); dulu satu query bisa
/// membawa ~330 ID fakta di `refs` walau teks hanya menampilkan 10.
const MAX_FACTS_FACTOR: usize = 3;

/// Porsi kata topik query (tanpa stopword, dibandingkan per akar kata) yang muncul di teks.
/// Akar kata agar "memperbaikinya" cocok dengan "perbaikan" dan "membengkak" dengan
/// "pembengkakan".
pub(crate) fn topic_overlap(query_stems: &HashSet<String>, text: &str) -> f32 {
    if query_stems.is_empty() {
        return 0.0;
    }
    let t: HashSet<String> = tokens(text).iter().filter(|w| w.chars().count() > 2).map(|w| stem_word(w)).collect();
    query_stems.iter().filter(|q| t.contains(*q) || t.iter().any(|w| same_root(q, w))).count() as f32 / query_stems.len() as f32
}

/// Dua akar kata yang berbeda hanya di ekor: stemmer ringan memberi "bengkak" untuk
/// "membengkak" tetapi "bengka" untuk "pembengkakan" (akhiran "-kan" terkupas lebih dulu).
/// Sama bila awalan bersama ≥ 5 huruf dan ≥ 80% dari akar yang lebih pendek.
fn same_root(a: &str, b: &str) -> bool {
    let common = a.chars().zip(b.chars()).take_while(|(x, y)| x == y).count();
    let shorter = a.chars().count().min(b.chars().count());
    common >= 5 && common * 5 >= shorter * 4
}

/// Bonus konsensus multi-jalur: hanya jalur pencarian (vektor/fulltext/graf) yang dihitung.
/// "project"/"group" adalah label lingkup yang sudah diberi bobotnya sendiri; dulu ikut
/// dihitung sehingga episode proyek mendapat +0,08 ganda.
pub(crate) fn consensus_boost(via: &[String]) -> f32 {
    let paths = via.iter().filter(|v| matches!(v.as_str(), "vector" | "fulltext" | "graph")).count();
    1.0 + 0.08 * paths.saturating_sub(1) as f32
}

/// Akar kata topik query (lihat [`topic_overlap`]).
pub(crate) fn query_stems(query: &str) -> HashSet<String> {
    content_tokens(query).iter().map(|w| stem_word(w)).collect()
}

/// Apakah episode cukup didukung untuk tampil: kosinus tinggi, cukup kata topik bersama,
/// menyebut entitas yang dinamai di query, atau (berlingkup proyek) episode proyek itu
/// sendiri dengan separuh kata topik query. Hanya ditemukan jalur vektor dengan kosinus
/// rendah, atau hanya karena milik proyek, tidak cukup: dulu episode proyek lolos dengan
/// kosinus ≥ `min_sim` (0,35) atau satu kata kebetulan, padahal derau bge-m3 0,32-0,43,
/// sehingga query apa pun berlingkup proyek selalu `found:true`.
/// Kata topik bersama dianggap cukup tanpa dukungan vektor hanya bila hampir semuanya cocok:
/// dua kata umum ("nama", "anak") dari "nama istri anak" cocok dengan catatan constraint tabel.
const TOPIC_STRONG_OVERLAP: f32 = 0.75;

/// `sim` = kosinus query terhadap episode, `None` bila embedding query tidak tersedia
/// (maka kecocokan kata cukup).
pub(crate) fn episode_supported(
    sim: Option<f32>,
    topic: f32,
    names_query_entity: bool,
    own_project: bool,
    min_sim: f32,
    relevance_sim: f32,
) -> bool {
    let lexical = match sim {
        None => topic >= TOPIC_MIN_OVERLAP,
        Some(s) => topic >= TOPIC_STRONG_OVERLAP || (topic >= TOPIC_MIN_OVERLAP && s >= (min_sim + relevance_sim) / 2.0),
    };
    let s = sim.unwrap_or(0.0);
    s >= relevance_sim || lexical || names_query_entity || (own_project && topic >= TOPIC_MIN_OVERLAP)
}

/// Kecocokan kata sederhana antara query dan teks (0..1).
fn overlap(query_toks: &HashSet<String>, text: &str) -> f32 {
    if query_toks.is_empty() {
        return 0.0;
    }
    let t: HashSet<String> = tokens(text).into_iter().filter(|w| w.chars().count() > 2).collect();
    query_toks.iter().filter(|q| t.contains(*q)).count() as f32 / query_toks.len() as f32
}

impl Retriever {
    /// Entitas yang disebut di query: n-gram (1..3 kata) dicocokkan ke alias dalam satu batch query.
    pub async fn entities_in_query(&self, subject: &str, query: &str) -> Result<Vec<Entity>> {
        let toks = tokens(query);
        let mut grams: Vec<String> = Vec::new();
        let mut tried = HashSet::new();
        for n in (1..=3).rev() {
            for w in toks.windows(n) {
                let gram = w.join(" ");
                if gram.chars().count() < 3 || tried.len() > 40 || !tried.insert(gram.clone()) {
                    continue;
                }
                grams.push(gram);
            }
        }
        if grams.is_empty() {
            return Ok(vec![]);
        }
        Ok(self.store.entities_by_aliases(subject, &grams).await?)
    }

    pub async fn recall(&self, q: &RecallQuery) -> Result<RecallResult> {
        let rc = &self.cfg.retrieval;
        let limit = q.limit.unwrap_or(rc.top_k).clamp(1, 50);
        let today = memory_core::time::today_iso();
        let reference = q.as_of.clone().unwrap_or(today);
        let to = match (&q.to, &q.as_of) {
            (Some(t), Some(a)) => Some(t.clone().min(a.clone())),
            (t, a) => t.clone().or(a.clone()),
        };
        let qvec = match self.embedder.embed_one(&q.query).await {
            Ok(v) => Some(v),
            Err(e) => {
                tracing::warn!(error = %e, "embedding query recall gagal, lanjut dengan pencarian fulltext dan graph");
                None
            }
        };
        let index = self.store.vector_index();
        let want_project = q.project.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let recent_intent = q.as_of.is_none() && has_recency_intent(&q.query);

        // 1. Kandidat episode & entitas dari tiga jalur secara paralel.
        let v_fut = async {
            match &qvec {
                Some(v) => {
                    Ok::<_, crate::RetrieveError>(index.search("episode", &q.subject, v, rc.candidate_k, "status = 'active'").await?)
                }
                None => Ok(vec![]),
            }
        };
        let ev_fut = async {
            match &qvec {
                Some(v) => Ok::<_, crate::RetrieveError>(index.search("entity", &q.subject, v, 5, "status != 'merged'").await?),
                None => Ok(vec![]),
            }
        };
        let fts_fut = async { Ok::<_, crate::RetrieveError>(self.store.fulltext_episodes(&q.subject, &q.query, rc.candidate_k).await?) };
        let ent_fut = self.entities_in_query(&q.subject, &q.query);
        let proj_fut = async {
            match want_project {
                Some(proj) => {
                    let (ents, names, metas) = tokio::try_join!(
                        self.store.entities_by_alias(&q.subject, proj),
                        self.store.project_names(&q.subject, proj),
                        async { if q.skip_group { Ok(vec![]) } else { self.store.list_project_meta(&q.subject).await } },
                    )?;
                    let cwds: Vec<String> = if metas.is_empty() {
                        vec![]
                    } else {
                        self.store.list_sessions(&q.subject, &names, 3).await?.into_iter().filter_map(|s| s.cwd).collect()
                    };
                    let group = memory_core::project::resolve_group(&metas, proj, cwds.iter().map(String::as_str));
                    Ok::<_, crate::RetrieveError>((ents, names, group))
                }
                None => Ok((vec![], vec![], None)),
            }
        };

        let (vhits, ehits, fts_hits, mut entities, (proj_ents, mut project_names, group)) =
            tokio::try_join!(v_fut, ev_fut, fts_fut, ent_fut, proj_fut)?;
        // Grup proyek: nama repo saudara. Bila yang diminta adalah nama grup/payung
        // (mis. `VOLTUNES`), seluruh anggota grup dianggap bagian proyek itu.
        let group_names: Vec<String> = group.as_ref().map(crate::group_names).unwrap_or_default();
        if group.as_ref().is_some_and(|g| g.is_umbrella) {
            for n in &group_names {
                if !project_names.contains(n) {
                    project_names.push(n.clone());
                }
            }
        }
        let in_group = |p: &str| group_names.iter().any(|n| memory_core::project::same_project(p, n));
        // Entitas yang benar-benar dinamai di query (bukan entitas proyek dari argumen `project`
        // atau tetangga vektor): episode yang menyebutnya relevan walau kata lainnya berbeda.
        let query_named: HashSet<String> = entities.iter().filter(|e| !e.is_self).map(|e| e.id.clone()).collect();
        let mut sims: HashMap<String, f32> = vhits.iter().map(|h| (h.id.clone(), h.similarity)).collect();
        let qstems = query_stems(&q.query);

        let best_sim = vhits.first().map(|h| h.similarity).unwrap_or(0.0);
        let vlist: Vec<String> = vhits.iter().filter(|h| h.similarity >= rc.min_similarity * 0.8).map(|h| h.id.clone()).collect();
        let flist: Vec<String> = fts_hits.into_iter().map(|(id, _)| id).collect();

        let mut proj_ent_ids: HashSet<String> = HashSet::new();
        for e in proj_ents {
            proj_ent_ids.insert(e.id.clone());
            if !entities.iter().any(|x| x.id == e.id) {
                entities.push(e);
            }
        }
        for h in ehits {
            if h.similarity >= 0.6
                && !entities.iter().any(|e| e.id == h.id)
                && let Some(e) = self.store.get_entity(&h.id).await?
            {
                entities.push(e);
            }
        }

        // Ekspansi graph (batch): episode yang menyebut entitas + tetangga kekerabatan (hop 2) + episode proyek.
        // Benih graf tanpa entitas proyek filter (walau query menyebutnya, "rustfmt di ENGRAM"):
        // proyek sudah tercakup jalur proyek (`plist`) dan bobot proyek. Dulu ia ikut menjadi
        // benih sehingga setiap episode yang menyebut ENGRAM (rollup raksasa terbanyak) mendapat
        // skor RRF graf + bonus konsensus.
        let non_self_ids: Vec<String> =
            entities.iter().filter(|e| !e.is_self && !proj_ent_ids.contains(&e.id)).map(|e| e.id.clone()).collect();
        let graph_fut = self.store.episodes_mentioning_any(&non_self_ids, (non_self_ids.len() * 20).clamp(20, 100));
        let kin_fut = async {
            if rc.graph_hops >= 2 && !non_self_ids.is_empty() { self.store.kin_touching_any(&non_self_ids).await } else { Ok(vec![]) }
        };
        let plist_fut = async {
            match want_project {
                Some(proj) => {
                    self.store
                        .list_episodes(
                            &q.subject,
                            &memory_store::EpisodeFilter {
                                status: Some(EpisodeStatus::Active),
                                project: Some(proj.to_string()),
                                projects: project_names.clone(),
                                limit: 40,
                                newest_first: true,
                                ..Default::default()
                            },
                        )
                        .await
                }
                None => Ok(vec![]),
            }
        };

        let (graph_eps, kin_edges, proj_eps) = tokio::try_join!(graph_fut, kin_fut, plist_fut)?;
        let mut glist: Vec<String> = Vec::new();
        for ep in graph_eps {
            if !glist.contains(&ep.id) {
                glist.push(ep.id);
            }
        }
        let mut hop2: Vec<String> = Vec::new();
        if !kin_edges.is_empty() {
            let mut neighbor_ids: Vec<String> = Vec::new();
            for k in kin_edges {
                let other = if non_self_ids.contains(&k.from) { k.to } else { k.from };
                if !non_self_ids.contains(&other) && !neighbor_ids.contains(&other) {
                    neighbor_ids.push(other);
                }
            }
            for ep in self.store.episodes_mentioning_any(&neighbor_ids, 20).await? {
                if !hop2.contains(&ep.id) && !glist.contains(&ep.id) {
                    hop2.push(ep.id);
                }
            }
        }
        let mut plist: Vec<String> = Vec::new();
        for ep in proj_eps {
            if !plist.contains(&ep.id) {
                plist.push(ep.id);
            }
        }
        let fused = rrf(&[vlist.clone(), flist.clone(), glist.clone(), hop2.clone(), plist.clone()], rc.rrf_k);

        // 2. Muat, saring temporal & rerank lintas-sinyal (RRF + simbol kode + kemiripan semantik judul/konsep + konsensus jalur).
        let ids: Vec<String> = fused.iter().take(rc.candidate_k).map(|(id, _)| id.clone()).collect();
        let eps = self.store.episodes_by_ids(&ids).await?;
        // Kosinus juga untuk kandidat dari jalur fulltext/graf/proyek (gerbang relevansi di bawah).
        if let Some(qv) = &qvec {
            let missing: Vec<String> = ids.iter().filter(|i| !sims.contains_key(i.as_str())).cloned().collect();
            match self.store.episode_similarities(&missing, qv).await {
                Ok(m) => sims.extend(m),
                Err(e) => tracing::warn!(error = %e, "kosinus kandidat recall gagal; gerbang memakai kecocokan kata"),
            }
        }
        let by_id: HashMap<&str, &Episode> = eps.iter().map(|e| (e.id.as_str(), e)).collect();
        let ep_belongs_to_project = |e: &Episode, wp: &str| -> bool {
            let nwp = normalize(wp);
            plist.contains(&e.id)
                || e.project.as_deref().is_some_and(|ep| {
                    memory_core::project::same_project(ep, wp) || project_names.iter().any(|n| memory_core::project::same_project(ep, n))
                })
                // Menyebut entitas proyek hanya berarti milik proyek bila episode tidak punya proyek
                // sendiri: dulu rollup tabular-client/VISVA/VOLTUNES yang sekadar menyebut "Engram"
                // mendapat bobot proyek ×1,35 dan mengalahkan episode ENGRAM yang tepat.
                || (e.project.is_none() && e.entity_ids.iter().any(|eid| proj_ent_ids.contains(eid)))
                || (e.project.is_none() && !nwp.is_empty() && normalize(&e.text).contains(&nwp))
        };
        let mut hits: Vec<EpisodeHit> = Vec::new();
        for (id, score) in &fused {
            let Some(e) = by_id.get(id.as_str()) else { continue };
            if !episode_in_window(e, q.from.as_deref(), to.as_deref()) {
                continue;
            }
            let mut via = vec![];
            if vlist.contains(id) {
                via.push("vector".to_string());
            }
            if flist.contains(id) {
                via.push("fulltext".to_string());
            }
            if glist.contains(id) || hop2.contains(id) {
                via.push("graph".to_string());
            }
            let proj_match = want_project.is_some_and(|wp| ep_belongs_to_project(e, wp));
            let group_match = !proj_match && e.project.as_deref().is_some_and(in_group);
            let sim = qvec.as_ref().map(|_| sims.get(id.as_str()).copied().unwrap_or(0.0));
            let topic = topic_overlap(&qstems, &format!("{} {} {} {}", e.title, e.summary, e.concepts.join(" "), e.text));
            // Menyebut proyek yang sudah menjadi filter bukan bukti topik: semua episodenya menyebutnya.
            let names_query_entity = e.entity_ids.iter().any(|eid| query_named.contains(eid) && !proj_ent_ids.contains(eid));
            if !episode_supported(sim, topic, names_query_entity, proj_match || group_match, rc.min_similarity, rc.relevance_min_similarity)
            {
                continue;
            }
            if proj_match {
                via.push("project".to_string());
            } else if group_match {
                via.push("group".to_string());
            }
            let proj_boost = match want_project {
                Some(_) if proj_match => 1.35,
                Some(_) if group_match => 1.0,
                Some(_) if e.project.is_some() => 0.65,
                _ => 1.0,
            };
            // Reranker lintas-sinyal: konsensus multi-jalur + simbol kode/berkas + keselarasan judul/konsep
            let consensus_boost = consensus_boost(&via);
            let mut touched_files = e.files_modified.clone();
            touched_files.extend(e.files_read.iter().cloned());
            let sym_bonus = code_symbol_bonus(&q.query, &e.title, &e.text, &touched_files);
            let meta_text = format!("{} {} {}", e.title, e.summary, e.concepts.join(" "));
            let align_bonus = 0.25 * semantic_text_similarity(&q.query, &meta_text);
            // Kecocokan kata topik di seluruh episode: episode diagnosis "ENGRAM-DATA membengkak 38GB"
            // harus menang atas rollup yang hanya ditemukan lewat graf proyek.
            let rerank_mult = consensus_boost * (1.0 + sym_bonus + align_bonus) * (0.75 + 0.5 * topic);
            // Niat waktu ("sesi terakhir", "kemarin", "latest"): episode baru naik tajam,
            // tanpa ini episode 2026-11-02 mengalahkan episode hari ini untuk "perbaikan terakhir".
            let recency_mult = if recent_intent { recency_boost(&episode_day_of(e), &reference) } else { 1.0 };
            // Rollup raksasa (puluhan ribu token) cocok dengan hampir semua query lewat fulltext/graf
            // dan mahal bila diambil; turunkan sedikit agar episode spesifik menang bila setara.
            let size_mult = if e.approx_tokens() > GIANT_EPISODE_TOKENS { 0.75 } else { 1.0 };

            hits.push(EpisodeHit {
                id: e.id.clone(),
                title: e.title.clone(),
                summary: e.summary.clone(),
                excerpt: truncate_chars(&e.text, 600),
                time: e.time_label(),
                time_start: e.time_start.clone(),
                date: e.index_date(),
                life_phase: e.life_phase.clone(),
                project: e.project.clone(),
                obs_type: e.obs_type.clone(),
                retell_count: e.retell_count,
                approx_tokens: e.approx_tokens(),
                score: *score
                    * (1.0 + 0.05 * e.retell_count.min(10) as f32)
                    * (0.75 + 0.5 * e.importance)
                    * proj_boost
                    * rerank_mult
                    * recency_mult
                    * size_mult,
                via,
            });
        }
        hits.sort_by(|a, b| b.score.total_cmp(&a.score));
        if want_project.is_some() {
            prune_foreign_hits(&mut hits);
        }
        // Dua observasi kembar (satu perbaikan dicatat dari dua giliran sesi) cukup sekali.
        let mut kept: Vec<EpisodeHit> = Vec::with_capacity(hits.len().min(limit));
        for h in hits {
            if kept.len() >= limit {
                break;
            }
            let dup = by_id
                .get(h.id.as_str())
                .is_some_and(|e| kept.iter().any(|k| by_id.get(k.id.as_str()).is_some_and(|ke| crate::near_duplicate_episode(ke, e))));
            if !dup {
                kept.push(h);
            }
        }
        let mut hits = kept;

        // 3. Fakta: ambil secara batch, skor hibrida (stem/trigram + bukti episode), dan isolasi per proyek bila diminta.
        // Tanpa stopword: "dan"/"cara" di query tidak boleh dihitung sebagai kecocokan topik.
        let qtoks: HashSet<String> = content_tokens(&q.query);
        let mut facts: Vec<(Fact, f32)> = Vec::new();
        if q.wants("fact") {
            let self_id = self.store.get_subject(&q.subject).await?.and_then(|s| s.self_entity);
            let mut ent_ids: Vec<String> = entities.iter().map(|e| e.id.clone()).collect();
            ent_ids.extend(self_id.clone());
            for h in hits.iter().take(5) {
                if let Some(e) = by_id.get(h.id.as_str()) {
                    ent_ids.extend(e.entity_ids.iter().cloned());
                }
            }
            ent_ids.sort();
            ent_ids.dedup();
            ent_ids.truncate(30);

            let top_eps: HashSet<&str> = hits.iter().map(|h| h.id.as_str()).collect();
            // Entitas proyek filter ikut `entities` (untuk mengambil faktanya), tetapi bukan
            // "disebut query": dulu itu memberi setiap fakta proyek bonus nama, sehingga
            // "resep rendang nenek" berlingkup ENGRAM tetap memunculkan "Engram memakai stemmer".
            let named: HashSet<&str> = entities.iter().map(|e| e.id.as_str()).filter(|id| !proj_ent_ids.contains(*id)).collect();
            let raw_facts = self.store.facts_for_entities(&ent_ids).await?;

            // Bila difilter berdasarkan proyek (`want_project`), muat episode bukti fakta yang belum ada di `by_id`
            // dalam satu batch query agar kita dapat memverifikasi atribusi proyek tiap fakta secara akurat.
            let mut ev_eps_map: HashMap<String, Episode> = eps.iter().map(|e| (e.id.clone(), e.clone())).collect();
            if want_project.is_some() {
                let mut missing_ev_ids: Vec<String> = raw_facts
                    .iter()
                    .flat_map(|f| f.evidence.iter().map(|ev| ev.episode_id.clone()))
                    .filter(|id| !ev_eps_map.contains_key(id))
                    .collect();
                missing_ev_ids.sort();
                missing_ev_ids.dedup();
                for ep in self.store.episodes_by_ids(&missing_ev_ids).await? {
                    ev_eps_map.insert(ep.id.clone(), ep);
                }
            }

            let fact_belongs_to_project = |f: &Fact, wp: &str| -> bool {
                if proj_ent_ids.contains(&f.entity_id) || f.object_entity.as_deref().is_some_and(|o| proj_ent_ids.contains(o)) {
                    return true;
                }
                let nwp = normalize(wp);
                if !nwp.is_empty() && (normalize(&f.object_text).contains(&nwp) || normalize(&f.predicate).contains(&nwp)) {
                    return true;
                }
                f.evidence.iter().any(|ev| {
                    plist.contains(&ev.episode_id)
                        || ev_eps_map
                            .get(&ev.episode_id)
                            .is_some_and(|ep| ep_belongs_to_project(ep, wp) || ep.project.as_deref().is_some_and(in_group))
                })
            };

            for f in raw_facts {
                if matches!(f.status, FactStatus::Rejected | FactStatus::Quarantined) || facts.iter().any(|(x, _)| x.id == f.id) {
                    continue;
                }
                if let Some(wp) = want_project
                    && !fact_belongs_to_project(&f, wp)
                {
                    continue;
                }
                let text = format!("{} {} {}", f.predicate, f.object_text, f.category.replace('_', " "));
                let topic = overlap(&qtoks, &text).max(semantic_text_similarity(&q.query, &text));
                let about_self = self_id.as_deref() == Some(f.entity_id.as_str());
                // Fakta tentang subjek sendiri ("Pamungkas Jayuda memeriksa server engram") ikut
                // setiap kali buktinya berasal dari episode teratas, walau tidak menyangkut
                // pertanyaannya. Untuk subjek, wajib ada kecocokan topik sendiri.
                // Kemiripan trigram tidak cukup untuk subjek: "nama istri" cocok dengan "u.nama_unit".
                if about_self && (topic < SELF_FACT_MIN_TOPIC || topic_overlap(&qstems, &text) < TOPIC_MIN_OVERLAP) {
                    continue;
                }
                let names_entity = |id: &str| named.contains(id) && self_id.as_deref() != Some(id);
                let names_any = names_entity(&f.entity_id) || f.object_entity.as_deref().is_some_and(names_entity);
                // Bonus bukti saja tidak cukup: "resep rendang nenek" menarik 18 fakta tentang Engram
                // hanya karena catatan audit yang menyebut frasa itu masuk hasil teratas.
                if !names_any && topic_overlap(&qstems, &text) == 0.0 {
                    continue;
                }
                let mut s = topic;
                if f.evidence.iter().any(|e| top_eps.contains(e.episode_id.as_str())) {
                    s += 0.5;
                }
                if names_any {
                    s += 0.3;
                }
                if s >= 0.3 {
                    facts.push((f, s));
                }
            }
            facts.sort_by(|a, b| b.1.total_cmp(&a.1));
            facts.truncate(limit * 2);
            // Riwayat kategori yang sama ikut untuk kategori eksklusif (atau saat tidak dibatasi proyek)
            // agar perubahan masa lalu terlihat utuh tanpa membocorkan fakta non-eksklusif proyek lain.
            let cats: HashSet<(String, String)> = facts
                .iter()
                .filter(|(f, _)| f.exclusive || f.supersedes.is_some() || f.superseded_by.is_some() || want_project.is_none())
                .map(|(f, _)| (f.entity_id.clone(), f.category.clone()))
                .collect();
            for (eid, cat) in cats {
                for f in self.store.facts_in_category(&eid, &cat).await? {
                    if let Some(wp) = want_project
                        && !fact_belongs_to_project(&f, wp)
                    {
                        continue;
                    }
                    if !facts.iter().any(|(x, _)| x.id == f.id) {
                        facts.push((f, 0.1));
                    }
                }
            }
            // Jendela waktu & as_of: buang yang tidak memotong jendela / belum terjadi.
            facts.truncate(limit * MAX_FACTS_FACTOR);
            facts.retain(|(f, _)| {
                let after_from = q.from.as_deref().is_none_or(|fr| f.valid_to.as_deref().is_none_or(|t| t >= fr));
                let before_to = to.as_deref().is_none_or(|t| f.valid_from.as_deref().is_none_or(|v| v <= t));
                after_from && before_to
            });
        }
        let mut names: HashMap<String, String> = HashMap::new();
        for (f, _) in &facts {
            if !names.contains_key(&f.entity_id) {
                let n = self.store.get_entity(&f.entity_id).await?.map(|e| e.name).unwrap_or_else(|| f.entity_id.clone());
                names.insert(f.entity_id.clone(), n);
            }
        }
        let mut fviews: Vec<FactView> = facts.iter().map(|(f, _)| fact_view(f, &names[&f.entity_id], &reference)).collect();
        fviews.sort_by(|a, b| {
            (a.entity.as_str(), a.category.as_str(), a.valid_from.as_deref()).cmp(&(
                b.entity.as_str(),
                b.category.as_str(),
                b.valid_from.as_deref(),
            ))
        });

        // 4. Prinsip & disposisi yang relevan dan sudah ada pada titik acuan.
        let mut principles = Vec::new();
        if q.wants("principle") {
            let all: Vec<Principle> = self
                .store
                .list_principles(&q.subject, Some(ReflectiveStatus::Active))
                .await?
                .into_iter()
                .filter(|p| p.valid_from.as_deref().is_none_or(|v| v <= reference.as_str()))
                .collect();
            if !all.is_empty() {
                if let Some(qv) = &qvec
                    && let Ok(vecs) = self
                        .embed_cached(&all.iter().map(|p| memory_core::text::principle_core(&p.statement).to_string()).collect::<Vec<_>>())
                        .await
                {
                    let common = crate::tools::common_stems(
                        all.iter().map(crate::tools::principle_lexical_text).collect::<Vec<_>>().iter().map(String::as_str),
                    );
                    let scored: Vec<((Principle, usize), f32, usize)> = all
                        .into_iter()
                        .zip(vecs)
                        .map(|(p, v)| {
                            let hits = crate::tools::rare_lexical_hits(&q.query, &crate::tools::principle_lexical_text(&p), &common);
                            ((p, hits), cosine(&v, qv), hits)
                        })
                        .collect();
                    // Saringan butuh SELURUH prinsip (skor-z terhadap median); baru sesudahnya:
                    // di recall prinsip hanya pelengkap, wajib ada token topik yang sama dengan query.
                    // Tanpa itu, query "perbaikan engram sesi terakhir" memunculkan prinsip "sistem stok".
                    let kept = crate::tools::filter_principle_scores(scored, rc.principle_min_relevance);
                    principles = kept.into_iter().filter(|((_, hits), _)| *hits > 0).take(MAX_PRINCIPLES).map(|((p, _), _)| p).collect();
                } else {
                    let mut scored: Vec<(Principle, f32)> = all
                        .into_iter()
                        .map(|p| {
                            let s = overlap(&qtoks, &format!("{} {}", p.statement, p.domain));
                            (p, s)
                        })
                        .filter(|(_, s)| *s >= LEXICAL_MIN_OVERLAP)
                        .collect();
                    scored.sort_by(|a, b| b.1.total_cmp(&a.1));
                    principles = scored.into_iter().take(MAX_PRINCIPLES).map(|(p, _)| p).collect();
                }
            }
        }
        let mut dispositions = Vec::new();
        // Sifat subjek melengkapi pertanyaan tentang orangnya, bukan pencarian teknis berlingkup
        // proyek: di sana satu kata yang kebetulan sama ("diperbaiki") memunculkan sifat acak.
        let explicit_dispositions = q.kinds.iter().any(|k| k == "disposition");
        if q.wants("disposition") && (want_project.is_none() || explicit_dispositions) {
            let nq = normalize(&q.query);
            let mut scored: Vec<(Disposition, f32)> = Vec::new();
            for d in self.store.list_dispositions(&q.subject).await? {
                let active = d.status == ReflectiveStatus::Active && d.valid_from.as_deref().is_none_or(|v| v <= reference.as_str());
                if !active {
                    continue;
                }
                let score = disposition_score(&qtoks, &nq, &d);
                if score >= LEXICAL_MIN_OVERLAP && (score >= 1.0 || disposition_hits(&qtoks, &d) >= min_disposition_hits(qtoks.len())) {
                    scored.push((d, score));
                }
            }
            scored.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| b.0.confidence.total_cmp(&a.0.confidence)));
            dispositions = scored.into_iter().take(MAX_DISPOSITIONS).map(|(d, _)| d).collect();
        }

        if !q.wants("episode") {
            hits.clear();
        }
        let any = !hits.is_empty() || !fviews.is_empty() || !principles.is_empty() || !dispositions.is_empty();
        let weak =
            best_sim < rc.min_similarity && flist.is_empty() && plist.is_empty() && entities.iter().all(|e| e.is_self) && fviews.is_empty();
        let mut result = RecallResult {
            found: any && !weak,
            note: None,
            episodes: hits,
            facts: fviews,
            principles,
            dispositions,
            context: String::new(),
        };
        if !result.found {
            result.episodes.clear();
            result.note = Some("Tidak ada catatan memori yang relevan untuk pertanyaan ini.".into());
        }
        let budget = q.budget.unwrap_or(rc.context_budget_tokens).clamp(200, 50_000);
        result.context = if q.index_mode() {
            // Fakta "peristiwa" sekali-pakai hanya tampil bila agent memang meminta fakta.
            let explicit_facts = q.kinds.iter().any(|k| k == "fact");
            crate::assemble_index(&result, &reference, q.as_of.is_some(), budget, explicit_facts)
        } else {
            crate::assemble_context(&result, &reference, q.as_of.is_some(), budget)
        };
        Ok(result)
    }
}

#[cfg(test)]
mod unit {
    use super::*;

    fn disposition(label: &str, description: &str) -> Disposition {
        serde_json::from_value(serde_json::json!({
            "id": "d1", "subject": "s", "kind": "trait", "label": label, "description": description,
            "confidence": 0.9, "evidence": [], "status": "active"
        }))
        .expect("disposition fixture")
    }

    #[test]
    fn stopwords_do_not_make_dispositions_relevant() {
        // Kasus nyata: query tentang SurrealKV cocok dengan 213 disposisi karena kata "dan"/"cara".
        let q = "kenapa vlog SurrealKV membengkak dan cara mengatasinya";
        let d = disposition("analitis dan berbasis bukti", "Subjek memeriksa data dan cara kerja sistem secara teliti.");
        assert!(disposition_score(&content_tokens(q), &normalize(q), &d) < LEXICAL_MIN_OVERLAP);
    }

    #[test]
    fn disposition_matches_on_label_or_topic() {
        let d = disposition("perfeksionis", "Subjek mengulang build sampai semua tes lolos.");
        let q = "apakah dia perfeksionis";
        assert_eq!(disposition_score(&content_tokens(q), &normalize(q), &d), 1.0);
        let q = "build tes lolos";
        assert!(disposition_score(&content_tokens(q), &normalize(q), &d) >= LEXICAL_MIN_OVERLAP);
    }

    #[test]
    fn one_generic_word_does_not_match_a_disposition() {
        let q = "siapa nama istri dan anak saya";
        let d = disposition("presisi debugging", "Subjek melaporkan lokasi galat berdasarkan nama berkas dan nomor baris.");
        let toks = content_tokens(q);
        assert!(disposition_hits(&toks, &d) < min_disposition_hits(toks.len()));
    }

    #[test]
    fn single_shared_word_does_not_make_long_query_match_disposition() {
        let q = "kenapa retell_count menggelembung dan bagaimana diperbaiki";
        let d = disposition("ketelitian dalam keamanan", "Subjek memastikan kredensial diperbaiki dan diuji otomatis.");
        let toks = content_tokens(q);
        assert!(disposition_hits(&toks, &d) < min_disposition_hits(toks.len()));
    }

    fn hit(id: &str, project: Option<&str>, via: &[&str], score: f32) -> EpisodeHit {
        EpisodeHit {
            id: id.into(),
            title: String::new(),
            summary: String::new(),
            excerpt: String::new(),
            time: String::new(),
            time_start: None,
            date: String::new(),
            life_phase: None,
            project: project.map(str::to_string),
            obs_type: None,
            retell_count: 0,
            approx_tokens: 0,
            score,
            via: via.iter().map(|v| v.to_string()).collect(),
        }
    }

    #[test]
    fn foreign_project_hits_must_be_close_to_best_own_hit() {
        let mut hits = vec![
            hit("own", Some("ENGRAM"), &["project", "fulltext"], 1.0),
            hit("strong-foreign", Some("VOLTUNES"), &["fulltext"], 0.6),
            hit("weak-foreign", Some("VOLTUNES"), &["fulltext"], 0.3),
            hit("no-project", None, &["vector"], 0.1),
            hit("group", Some("SIBLING"), &["group"], 0.05),
        ];
        prune_foreign_hits(&mut hits);
        assert_eq!(hits.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(), vec!["own", "strong-foreign", "no-project", "group"]);
    }

    #[test]
    fn vector_only_hits_need_high_similarity_or_shared_topic_words() {
        // Angka nyata bge-m3: "resep rendang nenek" vs laporan umur ayam = 0,41 tanpa kata sama.
        assert!(!episode_supported(Some(0.41), 0.0, false, false, 0.35, 0.45));
        // Episode diagnosis yang relevan: kosinus 0,59.
        assert!(episode_supported(Some(0.59), 0.0, false, false, 0.35, 0.45));
        // Kasus nyata: "nama" + "anak" cocok dengan catatan constraint tabel (kosinus 0,36): kata umum
        // tanpa dukungan vektor tidak cukup; semua kata cocok cukup.
        let q = query_stems("nama istri anak");
        let constraint = topic_overlap(&q, "generator nama unik untuk baris anak dan master");
        assert!(constraint >= TOPIC_MIN_OVERLAP);
        assert!(!episode_supported(Some(0.36), constraint, false, false, 0.35, 0.45));
        assert!(episode_supported(Some(0.30), topic_overlap(&q, "nama istri dan anak pertama"), false, false, 0.35, 0.45));
        // Tanpa embedding query, kecocokan kata separuh sudah cukup.
        assert!(episode_supported(None, constraint, false, false, 0.35, 0.45));
        // Entitas yang dinamai di query.
        assert!(episode_supported(Some(0.2), 0.0, true, false, 0.35, 0.45));
    }

    #[test]
    fn consensus_counts_only_retrieval_paths() {
        let v = |xs: &[&str]| xs.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(consensus_boost(&v(&["vector"])), 1.0);
        // "project"/"group" adalah label lingkup, bukan jalur pencarian yang setuju.
        assert_eq!(consensus_boost(&v(&["vector", "project"])), 1.0);
        assert_eq!(consensus_boost(&v(&["graph", "group"])), 1.0);
        assert!((consensus_boost(&v(&["vector", "fulltext", "project"])) - 1.08).abs() < 1e-6);
    }

    #[test]
    fn own_project_episode_needs_real_topic_support() {
        // Kosinus derau bge-m3 (0,32-0,43) atau satu kata kebetulan ("tahun" dari 6 kata
        // "resep rendang nenek di Padang tahun 1975") tidak cukup walau episodenya milik proyek.
        assert!(!episode_supported(Some(0.38), 0.0, false, true, 0.35, 0.45));
        assert!(!episode_supported(Some(0.43), 1.0 / 6.0, false, true, 0.35, 0.45));
        // Separuh kata topik cukup untuk episode proyek sendiri tanpa dukungan vektor,
        // sedangkan episode proyek lain masih butuh kosinus menengah.
        assert!(episode_supported(Some(0.30), 0.5, false, true, 0.35, 0.45));
        assert!(!episode_supported(Some(0.30), 0.5, false, false, 0.35, 0.45));
        assert!(episode_supported(Some(0.46), 0.0, false, true, 0.35, 0.45));
    }

    #[test]
    fn topic_overlap_matches_word_stems() {
        let q = query_stems("kenapa vault membengkak dan bagaimana memperbaikinya");
        assert!(topic_overlap(&q, "Diagnosis dan perbaikan pembengkakan vault ENGRAM-DATA") >= TOPIC_MIN_OVERLAP);
        assert_eq!(topic_overlap(&q, "Refactor kalkulasi umur ayam"), 0.0);
    }

    #[test]
    fn rrf_rewards_agreement() {
        let fused = rrf(&[vec!["a".into(), "b".into()], vec!["b".into(), "c".into()]], 60.0);
        assert_eq!(fused[0].0, "b");
    }
}
