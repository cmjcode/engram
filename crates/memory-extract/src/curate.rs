//! Kurasi manual memori oleh pengguna/agent: CRUD entitas dengan **nama sebagai identitas**.
//!
//! Aturan inti: nama dan alias unik per subjek (dibandingkan setelah `normalize`).
//! - Ganti nama ke nama yang belum dipakai: nama berubah, ID tetap, nama lama jadi alias.
//! - Ganti nama (atau tambah alias) ke nama milik entitas lain: keduanya **digabung** menjadi
//!   satu ID. Pemilik nama itu yang bertahan (kecuali entitas diri subjek, yang selalu
//!   bertahan); entitas yang diserap berstatus `merged` dan tidak tampil lagi.
//!
//! Merge dihitung lebih dulu di memori ([`MergePlan`]) lalu ditulis dalam **satu transaksi**,
//! sehingga gagal di tengah tidak meninggalkan entitas `merged` yang faktanya belum pindah.
//! Semua perubahan reversibel di tingkat data: tidak ada `DELETE` fisik untuk entitas, fakta,
//! atau kekerabatan, hanya status (`merged`, `rejected`, `retracted`) yang ikut tersinkron.

use std::collections::{HashMap, HashSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use memory_core::ids::{new_id, now_rfc3339};
use memory_core::model::*;
use memory_core::project::same_project;
use memory_core::text::normalize;
use memory_store::{alias_keys, entity_doc, fact_doc};

use crate::{ExtractError, Pipeline, Result, det_id};

/// Permintaan merge entitas manual.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct MergeEntitiesIn {
    /// ID entitas yang diserap (akan berstatus `merged`).
    pub from: String,
    /// ID entitas tujuan (tetap aktif).
    pub into: String,
    /// Nama kanonik baru untuk entitas tujuan (opsional); nama lama menjadi alias.
    #[serde(default)]
    pub canonical_name: Option<String>,
    /// Hanya hitung dampak tanpa menulis apa pun.
    #[serde(default)]
    pub dry_run: bool,
    /// Izinkan merge dua entitas berjenis berbeda (mis. `org` ke `project`).
    #[serde(default)]
    pub force: bool,
}

/// Hasil (atau pratinjau) merge entitas.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct MergeReport {
    pub dry_run: bool,
    pub from: Option<Entity>,
    pub into: Option<Entity>,
    /// Fakta yang pelaku/objeknya dipindah dari `from` ke `into`.
    pub facts_moved: usize,
    pub kin_moved: usize,
    pub episodes_moved: usize,
    /// Fakta kembar (predikat + objek sama) yang diserap setelah merge.
    pub facts_deduped: usize,
    /// Fakta yang pelaku dan objeknya menjadi entitas yang sama (mis. "FOX sama dengan
    /// FoxLogger"), ditolak karena tidak bermakna lagi.
    #[serde(default)]
    pub facts_self_rejected: usize,
    /// Kekerabatan kembar atau ke diri sendiri yang ditandai `retracted`.
    #[serde(default)]
    pub kin_retracted: usize,
    /// Review `entity_merge` terbuka yang ditutup/dialihkan karena merge ini.
    #[serde(default)]
    pub reviews_updated: usize,
    /// Metadata proyek (`tags`, `notes`, `repo`) yang digabung ke proyek tujuan.
    pub project_meta_merged: Vec<String>,
}

/// Perubahan entitas (CRUD). Field yang `None` tidak diubah.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct EntityEdit {
    /// Nama baru. Bila sudah dipakai entitas lain, keduanya digabung (perlu `merge=true`).
    #[serde(default)]
    pub name: Option<String>,
    /// Daftar alias lengkap pengganti. Alias yang dibuang diingat agar tidak hidup lagi saat sync.
    #[serde(default)]
    pub aliases: Option<Vec<String>>,
    #[serde(default)]
    pub kind: Option<EntityKind>,
    #[serde(default)]
    pub description: Option<String>,
    /// Setujui penggabungan bila nama/alias baru sudah dipakai entitas lain.
    /// Tanpa ini, bentrokan nama hanya menghasilkan pratinjau (`merge_required`).
    #[serde(default)]
    pub merge: bool,
}

/// Permintaan membuat entitas baru.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct EntityCreate {
    pub name: String,
    #[serde(default)]
    pub kind: EntityKind,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default)]
    pub description: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EditStatus {
    /// Tidak ada yang berubah.
    #[default]
    Unchanged,
    Updated,
    Created,
    /// `create`: nama sudah dipakai; `entity` adalah pemiliknya.
    Exists,
    /// Nama/alias bentrok dengan entitas lain; `merges` berisi pratinjau. Kirim ulang dengan `merge=true`.
    MergeRequired,
    /// Bentrokan nama diselesaikan dengan menggabungkan entitas.
    Merged,
}

/// Hasil operasi CRUD entitas.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct EditOutcome {
    pub status: EditStatus,
    /// Entitas hasil akhir (untuk `merge_required`: entitas yang sedang diedit, belum berubah).
    pub entity: Option<Entity>,
    /// Entitas lain yang memakai nama/alias yang sama.
    #[serde(default)]
    pub conflicts: Vec<Entity>,
    /// Laporan (atau pratinjau) setiap merge yang terjadi.
    #[serde(default)]
    pub merges: Vec<MergeReport>,
}

/// Sekelompok entitas aktif yang berbagi nama/alias (melanggar aturan nama unik).
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct DuplicateGroup {
    /// Kunci nama (sudah dinormalisasi) yang dipakai lebih dari satu entitas.
    pub keys: Vec<String>,
    /// Usulan entitas yang bertahan: diri subjek, lalu paling sering disebut, lalu paling lama.
    pub survivor: String,
    pub entities: Vec<Entity>,
}

/// Rencana merge yang sudah dihitung penuh; ditulis sekaligus oleh [`Pipeline::apply_merge`].
struct MergePlan {
    report: MergeReport,
    from: Entity,
    into: Entity,
    facts: Vec<Fact>,
    kin: Vec<Kin>,
    meta_put: Option<ProjectMeta>,
    meta_delete: Vec<String>,
    reviews: Vec<ReviewItem>,
}

fn fact_key(f: &Fact) -> (String, String, String, String) {
    (f.entity_id.clone(), normalize(&f.predicate), f.object_entity.clone().unwrap_or_default(), normalize(&f.object_text))
}

fn push_unique(list: &mut Vec<String>, v: &str) {
    let v = v.trim();
    if !v.is_empty() && !list.iter().any(|x| normalize(x) == normalize(v)) {
        list.push(v.to_string());
    }
}

fn kin_relation_str(k: &Kin) -> String {
    serde_json::to_value(k.relation).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default()
}

fn kin_doc(k: &Kin, now: &str) -> Value {
    let mut v = serde_json::to_value(k).unwrap_or_default();
    v["updated_at"] = json!(now);
    v
}

/// Alias bersih: dipangkas, tanpa duplikat (per kunci), tanpa yang sama dengan nama.
fn clean_aliases(name: &str, aliases: &[String]) -> Vec<String> {
    let name_key = normalize(name);
    let mut out: Vec<String> = Vec::new();
    for a in aliases {
        let k = normalize(a);
        if !k.is_empty() && k != name_key {
            push_unique(&mut out, a);
        }
    }
    out
}

/// Entitas yang bertahan dari sekelompok entitas bernama sama:
/// diri subjek, lalu paling sering disebut, lalu paling lama, lalu ID terkecil.
fn pick_survivor<'a>(group: impl IntoIterator<Item = &'a Entity>) -> Option<&'a Entity> {
    group.into_iter().min_by(|a, b| {
        b.is_self.cmp(&a.is_self).then(b.mention_count.cmp(&a.mention_count)).then(a.created_at.cmp(&b.created_at)).then(a.id.cmp(&b.id))
    })
}

impl Pipeline {
    /// Cari entitas aktif berdasarkan nama atau alias (substring, tanpa beda huruf/tanda baca).
    pub async fn find_entities(&self, subject: &str, query: &str, kind: Option<EntityKind>, limit: usize) -> Result<Vec<Entity>> {
        let q = normalize(query);
        if q.is_empty() {
            return Ok(vec![]);
        }
        let mut out = self.store.entities_by_alias(subject, query).await?;
        out.retain(|e| kind.is_none_or(|k| e.kind == k));
        for e in self.store.list_entities(subject, kind, 5000, 0).await? {
            if out.iter().any(|x| x.id == e.id) {
                continue;
            }
            if std::iter::once(&e.name).chain(e.aliases.iter()).any(|n| normalize(n).contains(&q)) {
                out.push(e);
            }
        }
        out.truncate(limit.max(1));
        Ok(out)
    }

    /// Entitas aktif selain `except` yang memakai salah satu nama ini.
    async fn name_owners(&self, subject: &str, names: &[String], except: &[&str]) -> Result<Vec<Entity>> {
        let mut owners = self.store.entities_by_aliases(subject, names).await?;
        owners.retain(|e| !except.contains(&e.id.as_str()));
        owners.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(owners)
    }

    /// Gabungkan entitas `from` ke `into` atas permintaan pengguna. Selain alias, episode,
    /// fakta, dan kekerabatan, fungsi ini juga mengganti nama kanonik, menyerap fakta kembar,
    /// merapikan kekerabatan, menggabung metadata proyek, dan mendukung `dry_run`.
    pub async fn merge_entities_manual(&self, subject: &str, req: &MergeEntitiesIn) -> Result<MergeReport> {
        let (from_id, into_id) = (req.from.trim(), req.into.trim());
        if from_id.is_empty() || into_id.is_empty() {
            return Err(ExtractError::Invalid("from dan into wajib diisi".into()));
        }
        let canonical = req.canonical_name.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let lock = self.subject_lock(subject).await;
        let _g = lock.lock().await;
        if let Some(c) = canonical {
            let owners = self.name_owners(subject, &[c.to_string()], &[from_id, into_id]).await?;
            if let Some(o) = owners.first() {
                return Err(ExtractError::Invalid(format!("nama \"{c}\" sudah dipakai entitas lain: {} ({})", o.name, o.id)));
            }
        }
        let plan = self.plan_merge(subject, from_id, into_id, canonical, req.force).await?;
        if req.dry_run {
            let mut r = plan.report;
            r.dry_run = true;
            return Ok(r);
        }
        self.apply_merge(plan).await
    }

    /// Gabungkan entitas `from` ke `into` (jalur approve review `EntityMerge`).
    pub async fn merge_entities(&self, from: &str, into: &str) -> Result<()> {
        if from == into {
            return Ok(());
        }
        let a = self.store.get_entity(from).await?.ok_or_else(|| ExtractError::Invalid(format!("entitas {from} tidak ada")))?;
        let lock = self.subject_lock(&a.subject).await;
        let _g = lock.lock().await;
        // Idempoten: review lama bisa menunjuk entitas yang sudah digabung lewat jalur lain.
        let a = self.store.get_entity(from).await?.unwrap_or(a);
        if a.status == EntityStatus::Merged {
            return Ok(());
        }
        let b = self.store.resolve_entity(into).await?.ok_or_else(|| ExtractError::Invalid(format!("entitas {into} tidak ada")))?;
        if b.id == a.id {
            return Ok(());
        }
        let plan = self.plan_merge(&a.subject, &a.id, &b.id, None, true).await?;
        self.apply_merge(plan).await?;
        Ok(())
    }

    /// Hitung seluruh dampak merge `from` → `into` tanpa menulis apa pun.
    /// Pemanggil wajib memegang `subject_lock(subject)`.
    async fn plan_merge(&self, subject: &str, from_id: &str, into_id: &str, canonical: Option<&str>, force: bool) -> Result<MergePlan> {
        if from_id == into_id {
            return Err(ExtractError::Invalid("from dan into tidak boleh sama".into()));
        }
        let from = self.store.get_entity(from_id).await?.ok_or_else(|| ExtractError::Invalid(format!("entitas {from_id} tidak ada")))?;
        let into = self.store.get_entity(into_id).await?.ok_or_else(|| ExtractError::Invalid(format!("entitas {into_id} tidak ada")))?;
        if from.subject != subject || into.subject != subject {
            return Err(ExtractError::Invalid("kedua entitas harus milik subjek yang sama".into()));
        }
        if from.status == EntityStatus::Merged {
            return Err(ExtractError::Invalid(format!(
                "entitas {from_id} sudah digabung ke {}",
                from.merged_into.as_deref().unwrap_or("?")
            )));
        }
        if into.status == EntityStatus::Merged {
            return Err(ExtractError::Invalid(format!(
                "entitas tujuan {into_id} sudah digabung ke {}; pakai entitas itu sebagai tujuan",
                into.merged_into.as_deref().unwrap_or("?")
            )));
        }
        if from.is_self {
            return Err(ExtractError::Invalid("entitas diri subjek tidak boleh diserap; jadikan ia tujuan".into()));
        }
        if from.kind != into.kind && !force {
            return Err(ExtractError::Invalid(format!(
                "jenis entitas berbeda ({:?} vs {:?}); kirim force=true bila yakin",
                from.kind, into.kind
            )));
        }
        let now = now_rfc3339();

        // --- Entitas: `into` menyerap nama, sebutan, dan atribut `from`.
        let mut new_into = into.clone();
        let from_names: Vec<String> = std::iter::once(from.name.clone()).chain(from.aliases.iter().cloned()).collect();
        for n in &from_names {
            push_unique(&mut new_into.aliases, n);
        }
        if let Some(c) = canonical
            && c != new_into.name
        {
            let old = std::mem::replace(&mut new_into.name, c.to_string());
            push_unique(&mut new_into.aliases, &old);
        }
        new_into.aliases = clean_aliases(&new_into.name, &new_into.aliases);
        let live_keys = alias_keys(&new_into.name, &new_into.aliases);
        new_into.removed_aliases.retain(|k| !live_keys.contains(k));
        for e in &from.episode_ids {
            if !new_into.episode_ids.contains(e) {
                new_into.episode_ids.push(e.clone());
            }
        }
        new_into.mention_count += from.mention_count;
        new_into.status = EntityStatus::Confirmed;
        if new_into.gender.is_none() {
            new_into.gender = from.gender;
        }
        if new_into.description.is_empty() {
            new_into.description = from.description.clone();
        }
        new_into.curated_at = now.clone();
        let mut new_from = from.clone();
        new_from.status = EntityStatus::Merged;
        new_from.merged_into = Some(into.id.clone());
        new_from.curated_at = now.clone();

        // --- Fakta: pindahkan secara virtual, lalu tolak yang menunjuk diri dan serap yang kembar.
        let mut facts: Vec<Fact> = Vec::new();
        let mut facts_moved = 0usize;
        for mut f in self.store.facts_for_entity(from_id).await?.into_iter().chain(self.store.facts_for_entity(into_id).await?) {
            if facts.iter().any(|x| x.id == f.id) {
                continue;
            }
            let mut moved = false;
            if f.entity_id == from_id {
                f.entity_id = into_id.to_string();
                moved = true;
            }
            if f.object_entity.as_deref() == Some(from_id) {
                f.object_entity = Some(into_id.to_string());
                moved = true;
            }
            facts_moved += moved as usize;
            facts.push(f);
        }
        let mut changed_facts: HashSet<String> = HashSet::new();
        let mut facts_self_rejected = 0usize;
        for f in facts.iter_mut() {
            if f.status != FactStatus::Rejected && f.entity_id == into_id && f.object_entity.as_deref() == Some(into_id) {
                f.status = FactStatus::Rejected;
                f.ongoing = false;
                changed_facts.insert(f.id.clone());
                facts_self_rejected += 1;
            }
        }
        let mut facts_deduped = 0usize;
        let groups: Vec<Vec<String>> = duplicate_groups(&facts)
            .into_iter()
            .map(|g| {
                let mut ids: Vec<(String, String)> = g.iter().map(|f| (f.observed_at.clone(), f.id.clone())).collect();
                ids.sort();
                ids.into_iter().map(|(_, id)| id).collect()
            })
            .collect();
        for ids in groups {
            // Simpan yang paling lama dikenal, serap sisanya.
            let keep_id = ids[0].clone();
            let dups: Vec<Fact> = facts.iter().filter(|f| ids[1..].contains(&f.id)).cloned().collect();
            let keep = facts.iter_mut().find(|f| f.id == keep_id).expect("fakta keep ada");
            for dup in &dups {
                for ev in &dup.evidence {
                    if !keep.evidence.iter().any(|x| x.episode_id == ev.episode_id && x.quote == ev.quote) {
                        keep.evidence.push(ev.clone());
                    }
                }
                keep.confidence = keep.confidence.max(dup.confidence);
                if let Some(df) = &dup.valid_from
                    && keep.valid_from.as_ref().is_none_or(|kf| df < kf)
                {
                    keep.valid_from = Some(df.clone());
                }
            }
            changed_facts.insert(keep_id.clone());
            for f in facts.iter_mut().filter(|f| ids[1..].contains(&f.id)) {
                f.status = FactStatus::Rejected;
                f.superseded_by = Some(keep_id.clone());
                changed_facts.insert(f.id.clone());
                facts_deduped += 1;
            }
        }
        let facts: Vec<Fact> = facts.into_iter().filter(|f| changed_facts.contains(&f.id)).collect();

        // --- Kekerabatan: pindahkan, buang yang ke diri sendiri, satukan yang kembar.
        let mut kin: Vec<Kin> = self.store.kin_touching_any(&[from_id.to_string(), into_id.to_string()]).await?;
        let mut kin_moved = 0usize;
        for k in kin.iter_mut() {
            let mut moved = false;
            if k.from == from_id {
                k.from = into_id.to_string();
                moved = true;
            }
            if k.to == from_id {
                k.to = into_id.to_string();
                moved = true;
            }
            kin_moved += moved as usize;
        }
        let mut changed_kin: HashSet<String> = HashSet::new();
        let mut kin_retracted = 0usize;
        for k in kin.iter_mut().filter(|k| k.from == k.to) {
            k.retracted = true;
            changed_kin.insert(k.id.clone());
            kin_retracted += 1;
        }
        let mut by_edge: HashMap<(String, String, String), Vec<usize>> = HashMap::new();
        for (i, k) in kin.iter().enumerate().filter(|(_, k)| !k.retracted) {
            by_edge.entry((k.from.clone(), k.to.clone(), kin_relation_str(k))).or_default().push(i);
        }
        let mut edge_groups: Vec<Vec<usize>> = by_edge.into_values().filter(|g| g.len() > 1).collect();
        edge_groups.sort();
        for g in edge_groups {
            // ID deterministik edge ini diutamakan agar sebutan berikutnya (yang menghitung
            // ID yang sama) menambah bukti ke edge yang hidup, bukan ke tombstone.
            let canon = {
                let k = &kin[g[0]];
                det_id(&["kin", &k.from, &k.to, &kin_relation_str(k)])
            };
            let keep_i = *g
                .iter()
                .min_by(|&&a, &&b| {
                    let (ka, kb) = (&kin[a], &kin[b]);
                    (kb.id == canon)
                        .cmp(&(ka.id == canon))
                        .then(kb.confidence.partial_cmp(&ka.confidence).unwrap_or(std::cmp::Ordering::Equal))
                        .then(ka.created_at.cmp(&kb.created_at))
                        .then(ka.id.cmp(&kb.id))
                })
                .expect("grup tidak kosong");
            for &i in g.iter().filter(|&&i| i != keep_i) {
                let dup = kin[i].clone();
                let keep = &mut kin[keep_i];
                for ev in dup.evidence {
                    if !keep.evidence.iter().any(|x| x.episode_id == ev.episode_id) {
                        keep.evidence.push(ev);
                    }
                }
                keep.confidence = keep.confidence.max(dup.confidence);
                keep.inferred &= dup.inferred;
                keep.gender = keep.gender.or(dup.gender);
                keep.older = keep.older.or(dup.older);
                changed_kin.insert(keep.id.clone());
                kin[i].retracted = true;
                changed_kin.insert(kin[i].id.clone());
                kin_retracted += 1;
            }
        }
        let kin: Vec<Kin> = kin.into_iter().filter(|k| changed_kin.contains(&k.id)).collect();

        let episodes_moved = self.store.episodes_mentioning(from_id, 10_000).await?.len();

        // --- Metadata proyek milik nama-nama `from` digabung ke proyek tujuan.
        let into_names: Vec<String> =
            std::iter::once(into.name.clone()).chain(into.aliases.iter().cloned()).chain(canonical.map(str::to_string)).collect();
        let absorbed_metas: Vec<ProjectMeta> = self
            .store
            .list_project_meta(subject)
            .await?
            .into_iter()
            .filter(|m| from_names.iter().any(|n| same_project(&m.project, n)))
            .filter(|m| !into_names.iter().any(|n| same_project(&m.project, n)))
            .collect();
        let (meta_put, meta_delete) = if absorbed_metas.is_empty() {
            (None, vec![])
        } else {
            let target_name = new_into.name.clone();
            let prev = self.store.get_project_meta(subject, &target_name).await?;
            let mut tags: Vec<String> = prev.as_ref().map(|p| p.tags.clone()).unwrap_or_default();
            let mut notes = prev.as_ref().map(|p| p.notes.clone()).unwrap_or_default();
            let mut repo = prev.as_ref().and_then(|p| p.repo.clone());
            for m in &absorbed_metas {
                for t in &m.tags {
                    push_unique(&mut tags, t);
                }
                let n = m.notes.trim();
                if !n.is_empty() && !notes.contains(n) {
                    if !notes.trim().is_empty() {
                        notes.push_str("\n\n");
                    }
                    notes.push_str(n);
                }
                if repo.is_none() {
                    repo = m.repo.clone();
                }
            }
            let project = prev.as_ref().map(|p| p.project.clone()).unwrap_or(target_name);
            let merged = ProjectMeta::build(subject, &project, repo.as_deref(), &notes, &tags, prev.as_ref());
            let deletes = absorbed_metas.iter().filter(|m| m.id != merged.id).map(|m| m.id.clone()).collect();
            (Some(merged), deletes)
        };

        // --- Review `entity_merge` terbuka yang menyebut `from`: alihkan ke `into`, atau tutup
        // bila kini kedua sisinya entitas yang sama.
        let mut reviews = Vec::new();
        for mut r in self.store.list_reviews(subject, ReviewStatus::Open, Some(ReviewKind::EntityMerge), 1000).await? {
            if !r.targets.iter().any(|t| t == from_id) {
                continue;
            }
            for t in r.targets.iter_mut().filter(|t| *t == from_id) {
                *t = into_id.to_string();
            }
            for key in ["new", "existing"] {
                if r.payload[key].as_str() == Some(from_id) {
                    r.payload[key] = json!(into_id);
                }
            }
            let distinct: HashSet<&String> = r.targets.iter().collect();
            if distinct.len() <= 1 {
                r.status = ReviewStatus::Approved;
                r.note = Some(format!("digabung manual ke {}", new_into.name));
                r.resolved_at = Some(now.clone());
            }
            reviews.push(r);
        }

        let report = MergeReport {
            dry_run: false,
            from: Some(from),
            into: Some(into),
            facts_moved,
            kin_moved,
            episodes_moved,
            facts_deduped,
            facts_self_rejected,
            kin_retracted,
            reviews_updated: reviews.len(),
            project_meta_merged: absorbed_metas.iter().map(|m| m.project.clone()).collect(),
        };
        Ok(MergePlan { report, from: new_from, into: new_into, facts, kin, meta_put, meta_delete, reviews })
    }

    /// Tulis rencana merge dalam satu transaksi. Pemanggil wajib memegang `subject_lock`.
    async fn apply_merge(&self, plan: MergePlan) -> Result<MergeReport> {
        let MergePlan { mut report, from, into, facts, kin, meta_put, meta_delete, reviews } = plan;
        // Embedding dihitung sebelum transaksi; server embedding mati tidak boleh menggagalkan merge.
        let emb = match self.embedder.embed_one(&crate::resolve::entity_embed_text(&into)).await {
            Ok(v) => Some(v),
            Err(e) => {
                tracing::warn!(error = %e, entity = %into.id, "embedding entitas hasil merge gagal; disimpan tanpa embedding");
                None
            }
        };
        let now = now_rfc3339();
        let mut tx = self.store.tx();
        // 1. Alihkan semua rujukan (termasuk fakta `rejected` dan episode) ke `into`.
        let mut b = serde_json::Map::new();
        b.insert("mfrom".into(), json!(from.id));
        b.insert("minto".into(), json!(into.id));
        b.insert("mnow".into(), json!(now));
        tx.raw(
            "UPDATE fact SET entity_id = $minto, updated_at = $mnow WHERE entity_id = $mfrom RETURN NONE;
             UPDATE fact SET object_entity = $minto, updated_at = $mnow WHERE object_entity = $mfrom RETURN NONE;
             UPDATE kin SET from = $minto, updated_at = $mnow WHERE from = $mfrom RETURN NONE;
             UPDATE kin SET to = $minto, updated_at = $mnow WHERE to = $mfrom RETURN NONE;
             UPDATE episode SET entity_ids = array::union(array::complement(entity_ids, [$mfrom]), [$minto]), updated_at = $mnow WHERE entity_ids CONTAINS $mfrom RETURN NONE;",
            b,
        );
        // 2. Entitas, lalu record yang isinya berubah (menimpa hasil langkah 1).
        tx.upsert("entity", &into.id, &entity_doc(&into), emb.as_deref())?;
        tx.upsert("entity", &from.id, &entity_doc(&from), None)?;
        for f in &facts {
            tx.upsert("fact", &f.id, &fact_doc(f), None)?;
        }
        for k in &kin {
            tx.upsert("kin", &k.id, &kin_doc(k, &now), None)?;
        }
        if let Some(m) = &meta_put {
            tx.upsert("project_meta", &m.id, m, None)?;
        }
        for (i, id) in meta_delete.iter().enumerate() {
            let var = format!("mdel{i}");
            let mut b = serde_json::Map::new();
            b.insert(var.clone(), json!(id));
            tx.raw(&format!("DELETE type::record('project_meta', ${var}) RETURN NONE;"), b);
        }
        for r in &reviews {
            tx.upsert("review_item", &r.id, r, None)?;
        }
        tx.commit().await?;
        report.from = self.store.get_entity(&from.id).await?;
        report.into = self.store.get_entity(&into.id).await?;
        Ok(report)
    }

    /// Ubah nama/alias/jenis/deskripsi entitas. Nama adalah identitas: bila nama atau alias
    /// baru sudah dipakai entitas lain, hasilnya `merge_required` (pratinjau), atau dengan
    /// `merge=true` keduanya digabung menjadi satu ID.
    pub async fn update_entity(&self, subject: &str, id: &str, edit: &EntityEdit) -> Result<EditOutcome> {
        let lock = self.subject_lock(subject).await;
        let _g = lock.lock().await;
        let e = self.store.get_entity(id).await?.ok_or_else(|| ExtractError::Invalid(format!("entitas {id} tidak ada")))?;
        if e.subject != subject {
            return Err(ExtractError::Invalid("entitas bukan milik subjek ini".into()));
        }
        if e.status == EntityStatus::Merged {
            return Err(ExtractError::Invalid(format!("entitas {id} sudah digabung ke {}", e.merged_into.as_deref().unwrap_or("?"))));
        }
        if e.is_self && edit.kind.is_some_and(|k| k != EntityKind::Person) {
            return Err(ExtractError::Invalid("entitas diri subjek harus berjenis person".into()));
        }
        let new_name = match edit.name.as_deref().map(str::trim) {
            Some("") => return Err(ExtractError::Invalid("nama tidak boleh kosong".into())),
            Some(n) => n.to_string(),
            None => e.name.clone(),
        };
        let mut aliases = edit.aliases.clone().unwrap_or_else(|| e.aliases.clone());
        if edit.aliases.is_none() && new_name != e.name {
            // Nama lama tetap dikenali (ekstraksi berikutnya, `episode.project` lama).
            aliases.push(e.name.clone());
        }
        let aliases = clean_aliases(&new_name, &aliases);
        let keys = alias_keys(&new_name, &aliases);
        let conflicts = self.name_owners(subject, &keys, &[&e.id]).await?;

        if conflicts.is_empty() {
            let mut next = e.clone();
            next.name = new_name;
            next.aliases = aliases;
            if let Some(k) = edit.kind {
                next.kind = k;
            }
            if let Some(d) = &edit.description {
                next.description = d.trim().to_string();
            }
            if next == e {
                return Ok(EditOutcome { status: EditStatus::Unchanged, entity: Some(e), ..Default::default() });
            }
            for k in alias_keys(&e.name, &e.aliases).into_iter().filter(|k| !keys.contains(k)) {
                if !next.removed_aliases.contains(&k) {
                    next.removed_aliases.push(k);
                }
            }
            next.removed_aliases.retain(|k| !keys.contains(k));
            next.curated_at = now_rfc3339();
            self.put_entity_embedded(&next).await?;
            let entity = self.store.get_entity(&next.id).await?;
            return Ok(EditOutcome { status: EditStatus::Updated, entity, ..Default::default() });
        }

        // Bentrok: pemilik nama yang bertahan; entitas diri subjek selalu bertahan.
        let name_key = normalize(&new_name);
        let survivor: Entity = if e.is_self {
            e.clone()
        } else if let Some(s) = conflicts.iter().find(|c| c.is_self) {
            s.clone()
        } else if let Some(s) = conflicts.iter().find(|c| normalize(&c.name) == name_key) {
            s.clone()
        } else if let Some(s) = conflicts.iter().find(|c| alias_keys(&c.name, &c.aliases).contains(&name_key)) {
            s.clone()
        } else {
            pick_survivor(&conflicts).cloned().expect("konflik tidak kosong")
        };
        let absorbed: Vec<Entity> = std::iter::once(&e).chain(conflicts.iter()).filter(|x| x.id != survivor.id).cloned().collect();

        if !edit.merge {
            let mut merges = Vec::new();
            for a in &absorbed {
                let mut r = self.plan_merge(subject, &a.id, &survivor.id, None, true).await?.report;
                r.dry_run = true;
                merges.push(r);
            }
            return Ok(EditOutcome { status: EditStatus::MergeRequired, entity: Some(e), conflicts, merges });
        }

        let mut merges = Vec::new();
        for a in &absorbed {
            let plan = self.plan_merge(subject, &a.id, &survivor.id, None, true).await?;
            merges.push(self.apply_merge(plan).await?);
        }
        // Terapkan suntingan pada entitas yang bertahan.
        let mut s =
            self.store.get_entity(&survivor.id).await?.ok_or_else(|| ExtractError::Invalid(format!("entitas {} hilang", survivor.id)))?;
        if s.name != new_name {
            let old = std::mem::replace(&mut s.name, new_name.clone());
            push_unique(&mut s.aliases, &old);
        }
        for a in &aliases {
            push_unique(&mut s.aliases, a);
        }
        s.aliases = clean_aliases(&s.name, &s.aliases);
        let live = alias_keys(&s.name, &s.aliases);
        s.removed_aliases.retain(|k| !live.contains(k));
        if let Some(k) = edit.kind
            && !s.is_self
        {
            s.kind = k;
        }
        if let Some(d) = edit.description.as_deref().map(str::trim).filter(|d| !d.is_empty()) {
            s.description = d.to_string();
        }
        s.curated_at = now_rfc3339();
        self.put_entity_embedded(&s).await?;
        let entity = self.store.get_entity(&s.id).await?;
        Ok(EditOutcome { status: EditStatus::Merged, entity, conflicts, merges })
    }

    /// Buat entitas baru. Bila nama/alias sudah dipakai, kembalikan pemiliknya (`exists`).
    pub async fn create_entity(&self, subject: &str, req: &EntityCreate) -> Result<EditOutcome> {
        let name = req.name.trim();
        if name.is_empty() {
            return Err(ExtractError::Invalid("nama tidak boleh kosong".into()));
        }
        let lock = self.subject_lock(subject).await;
        let _g = lock.lock().await;
        let aliases = clean_aliases(name, &req.aliases);
        let keys = alias_keys(name, &aliases);
        let owners = self.name_owners(subject, &keys, &[]).await?;
        if !owners.is_empty() {
            let key = normalize(name);
            let entity = owners.iter().find(|o| normalize(&o.name) == key).or(owners.first()).cloned();
            return Ok(EditOutcome { status: EditStatus::Exists, entity, conflicts: owners, merges: vec![] });
        }
        let now = now_rfc3339();
        let e = Entity {
            id: new_id(),
            subject: subject.to_string(),
            kind: req.kind,
            name: name.to_string(),
            aliases,
            description: req.description.trim().to_string(),
            status: EntityStatus::Confirmed,
            created_at: now.clone(),
            curated_at: now,
            ..Default::default()
        };
        self.put_entity_embedded(&e).await?;
        let entity = self.store.get_entity(&e.id).await?;
        Ok(EditOutcome { status: EditStatus::Created, entity, ..Default::default() })
    }

    /// Kelompok entitas aktif yang berbagi nama/alias (data lama sebelum aturan nama unik,
    /// atau entitas sama yang lahir di dua perangkat sebelum sync). Tidak menulis apa pun.
    pub async fn duplicate_entities(&self, subject: &str) -> Result<Vec<DuplicateGroup>> {
        let ents = self.store.list_entities(subject, None, 100_000, 0).await?;
        // Union-find per kunci nama: A~B lewat "x" dan B~C lewat "y" menjadi satu kelompok.
        fn find(p: &mut [usize], mut i: usize) -> usize {
            while p[i] != i {
                p[i] = p[p[i]];
                i = p[i];
            }
            i
        }
        let mut parent: Vec<usize> = (0..ents.len()).collect();
        let mut owner: HashMap<String, usize> = HashMap::new();
        let mut shared: HashSet<String> = HashSet::new();
        for (i, e) in ents.iter().enumerate() {
            for k in alias_keys(&e.name, &e.aliases) {
                match owner.get(&k) {
                    Some(&j) => {
                        let (a, b) = (find(&mut parent, i), find(&mut parent, j));
                        parent[a] = b;
                        shared.insert(k);
                    }
                    None => {
                        owner.insert(k, i);
                    }
                }
            }
        }
        let mut groups: HashMap<usize, Vec<usize>> = HashMap::new();
        for i in 0..ents.len() {
            let r = find(&mut parent, i);
            groups.entry(r).or_default().push(i);
        }
        let mut out: Vec<DuplicateGroup> = groups
            .into_values()
            .filter(|g| g.len() > 1)
            .map(|g| {
                let members: Vec<Entity> = g.iter().map(|&i| ents[i].clone()).collect();
                let mut keys: Vec<String> =
                    members.iter().flat_map(|e| alias_keys(&e.name, &e.aliases)).filter(|k| shared.contains(k)).collect();
                keys.sort();
                keys.dedup();
                let survivor = pick_survivor(&members).map(|e| e.id.clone()).unwrap_or_default();
                DuplicateGroup { keys, survivor, entities: members }
            })
            .collect();
        out.sort_by(|a, b| a.keys.cmp(&b.keys));
        Ok(out)
    }

    /// Gabungkan satu kelompok entitas ke `survivor` (atau usulan otomatis bila `None`).
    /// `dry_run=true` hanya pratinjau.
    pub async fn merge_duplicate_group(
        &self,
        subject: &str,
        ids: &[String],
        survivor: Option<&str>,
        dry_run: bool,
    ) -> Result<Vec<MergeReport>> {
        let lock = self.subject_lock(subject).await;
        let _g = lock.lock().await;
        let mut members = Vec::new();
        for id in ids {
            match self.store.get_entity(id).await? {
                Some(e) if e.subject == subject && e.status != EntityStatus::Merged => members.push(e),
                Some(_) => {}
                None => return Err(ExtractError::Invalid(format!("entitas {id} tidak ada"))),
            }
        }
        if members.len() < 2 {
            return Ok(vec![]);
        }
        let keep = match survivor {
            Some(s) => {
                members.iter().find(|e| e.id == s).cloned().ok_or_else(|| ExtractError::Invalid(format!("{s} bukan anggota kelompok")))?
            }
            None => pick_survivor(&members).cloned().expect("anggota tidak kosong"),
        };
        if members.iter().any(|e| e.is_self && e.id != keep.id) {
            return Err(ExtractError::Invalid("entitas diri subjek harus menjadi yang bertahan".into()));
        }
        let mut out = Vec::new();
        for m in members.iter().filter(|e| e.id != keep.id) {
            let plan = self.plan_merge(subject, &m.id, &keep.id, None, true).await?;
            out.push(if dry_run {
                let mut r = plan.report;
                r.dry_run = true;
                r
            } else {
                self.apply_merge(plan).await?
            });
        }
        Ok(out)
    }

    async fn put_entity_embedded(&self, e: &Entity) -> Result<()> {
        let emb = match self.embedder.embed_one(&crate::resolve::entity_embed_text(e)).await {
            Ok(v) => Some(v),
            Err(err) => {
                tracing::warn!(error = %err, entity = %e.id, "embedding entitas gagal; disimpan tanpa embedding");
                None
            }
        };
        self.store.put_entity(e, emb.as_deref()).await?;
        Ok(())
    }
}

/// Kelompok fakta aktif (tidak ditolak) yang kembar: pelaku, predikat, dan objek sama.
fn duplicate_groups(facts: &[Fact]) -> Vec<Vec<&Fact>> {
    let mut by_key: HashMap<(String, String, String, String), Vec<&Fact>> = HashMap::new();
    for f in facts.iter().filter(|f| f.status != FactStatus::Rejected) {
        by_key.entry(fact_key(f)).or_default().push(f);
    }
    let mut groups: Vec<Vec<&Fact>> = by_key.into_values().filter(|g| g.len() > 1).collect();
    groups.sort_by(|a, b| a[0].id.cmp(&b[0].id));
    groups
}

/// Kurasi satu pelajaran proyek (konvensi/jebakan) oleh pengguna atau agent.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct LessonEdit {
    /// `archive` | `restore` | `edit` | `approve` (kandidat menjadi aktif) | `reject`
    /// (kandidat/aktif menjadi ditolak) | `supersede` (digantikan `replacement`) |
    /// `set_skill` (catat `skill_path`). Kosong = turunkan dari `status` atau sunting saja.
    #[serde(default)]
    pub action: Option<String>,
    /// `active` | `archived` (alternatif `action`, untuk PATCH API).
    #[serde(default)]
    pub status: Option<String>,
    /// Alasan arsip. Awali dengan `salah:` bila pelajaran keliru, agar tidak dihidupkan
    /// kembali oleh ekstraksi atau impor repo tim.
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub detail: Option<String>,
    /// `convention` | `correction` | `pitfall` | `discovery` | `workflow` | `debugging_pattern`.
    #[serde(default)]
    pub kind: Option<String>,
    /// Kapan pelajaran berlaku (pemicu: perintah, path, pesan galat).
    #[serde(default)]
    pub applicability: Option<String>,
    #[serde(default)]
    pub tags: Option<Vec<String>>,
    /// ID pelajaran pengganti untuk aksi `supersede` (harus `active`).
    #[serde(default)]
    pub replacement: Option<String>,
    /// Path `SKILL.md` untuk aksi `set_skill`; string kosong menghapusnya.
    #[serde(default)]
    pub skill_path: Option<String>,
}

/// Kandidat pelajaran yang ditulis orang atau agent dari sebuah sesi (bukan hasil ekstraksi).
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct LessonCreate {
    /// `convention` | `correction` | `pitfall` | `discovery` | `workflow` | `debugging_pattern`.
    pub kind: String,
    /// Kalimat imperatif pendek.
    pub title: String,
    /// Isi pelajaran: apa yang salah, apa yang berhasil, dan bagaimana memastikannya.
    pub detail: String,
    #[serde(default)]
    pub applicability: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    /// Sesi agent sumber pelajaran; proyeknya menjadi proyek pelajaran.
    #[serde(default)]
    pub session_id: Option<String>,
    /// Proyek pelajaran bila tidak ada `session_id` (atau untuk menimpa proyek sesi).
    #[serde(default)]
    pub project: Option<String>,
    /// ID event sesi (`ev:...`) yang menjadi bukti.
    #[serde(default)]
    pub evidence_events: Vec<String>,
}

fn clean_tags(tags: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for t in tags {
        let t = t.trim().trim_start_matches('#').to_lowercase();
        if !t.is_empty() && t.chars().count() <= 40 && !out.contains(&t) {
            out.push(t);
        }
    }
    out.truncate(12);
    out
}

impl Pipeline {
    /// Arsipkan, pulihkan, atau sunting pelajaran. Non-destruktif: arsip hanya mengubah
    /// status, sehingga pelajaran hilang dari `project_context` dan konteks awal sesi tetapi
    /// riwayat & buktinya tetap ada.
    pub async fn curate_lesson(&self, subject: &str, id: &str, e: &LessonEdit) -> Result<Lesson> {
        let id = id.trim().trim_start_matches("ls:");
        let lock = self.subject_lock(subject).await;
        let _g = lock.lock().await;
        let mut l = self.store.get_lesson(id).await?.ok_or_else(|| ExtractError::Invalid(format!("pelajaran {id} tidak ada")))?;
        if l.subject != subject {
            return Err(ExtractError::Invalid(format!("pelajaran {id} bukan milik subjek {subject}")));
        }
        let action = e.action.as_deref().map(str::trim).map(str::to_lowercase);
        let target = match (action.as_deref(), e.status.as_deref().map(str::trim)) {
            (Some("archive"), _) | (None, Some("archived")) => Some("archived"),
            (Some("restore"), _) | (None, Some("active")) => Some("active"),
            (Some("approve"), _) => Some("approved"),
            (Some("reject"), _) | (None, Some("rejected")) => Some("rejected"),
            (Some("supersede"), _) => Some("superseded"),
            (Some("edit" | "set_skill") | None, None) => None,
            (Some("edit" | "set_skill"), Some(s)) | (None, Some(s)) => {
                return Err(ExtractError::Invalid(format!("status tidak dikenal: {s} (active|archived|rejected)")));
            }
            (Some(a), _) => {
                return Err(ExtractError::Invalid(format!(
                    "aksi tidak dikenal: {a} (archive|restore|edit|approve|reject|supersede|set_skill)"
                )));
            }
        };
        let reason = e.reason.as_deref().map(str::trim).filter(|r| !r.is_empty());
        let now = now_rfc3339();
        // Keputusan atas kandidat menutup item review-nya (bila masih terbuka).
        let mut close_review: Option<ReviewStatus> = None;
        match target {
            Some("archived") => {
                l.status = "archived".into();
                l.archived_reason = reason.map(str::to_string).or(l.archived_reason.take());
                close_review = Some(ReviewStatus::Rejected);
            }
            Some("active") => {
                l.status = "active".into();
                l.archived_reason = None;
                l.superseded_by = None;
                close_review = Some(ReviewStatus::Approved);
            }
            Some("approved") => {
                if !matches!(l.status.as_str(), "candidate" | "active" | "rejected") {
                    return Err(ExtractError::Invalid(format!("pelajaran berstatus {} tidak bisa disetujui (pakai restore)", l.status)));
                }
                l.status = "active".into();
                l.archived_reason = None;
                l.review_note = reason.map(str::to_string);
                l.reviewed_at = Some(now.clone());
                close_review = Some(ReviewStatus::Approved);
            }
            Some("rejected") => {
                l.status = "rejected".into();
                l.review_note = reason.map(str::to_string).or(l.review_note.take());
                l.reviewed_at = Some(now.clone());
                close_review = Some(ReviewStatus::Rejected);
            }
            Some("superseded") => {
                let rid = e
                    .replacement
                    .as_deref()
                    .map(|r| r.trim().trim_start_matches("ls:"))
                    .filter(|r| !r.is_empty())
                    .ok_or_else(|| ExtractError::Invalid("supersede butuh `replacement` (ID pelajaran pengganti)".into()))?;
                if rid == l.id {
                    return Err(ExtractError::Invalid("pelajaran tidak bisa menggantikan dirinya sendiri".into()));
                }
                let rep = self
                    .store
                    .get_lesson(rid)
                    .await?
                    .ok_or_else(|| ExtractError::Invalid(format!("pelajaran pengganti {rid} tidak ada")))?;
                if rep.subject != subject || rep.status != "active" {
                    return Err(ExtractError::Invalid(format!(
                        "pelajaran pengganti {rid} harus milik subjek yang sama dan berstatus active (sekarang: {})",
                        rep.status
                    )));
                }
                l.status = "superseded".into();
                l.superseded_by = Some(rep.id);
                l.review_note = reason.map(str::to_string).or(l.review_note.take());
                l.reviewed_at = Some(now.clone());
                close_review = Some(ReviewStatus::Rejected);
            }
            _ => {}
        }
        if let Some(a) = e.applicability.as_deref() {
            l.applicability = a.trim().to_string();
        }
        if let Some(t) = e.tags.as_deref() {
            l.tags = clean_tags(t);
        }
        if action.as_deref() == Some("set_skill") {
            l.skill_path = e.skill_path.as_deref().map(str::trim).filter(|p| !p.is_empty()).map(str::to_string);
        }
        if let Some(t) = e.title.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
            let key = Lesson::title_key_of(t);
            if key.is_empty() {
                return Err(ExtractError::Invalid("judul pelajaran kosong setelah dinormalisasi".into()));
            }
            if key != l.title_key
                && let Some(other) = self.store.lesson_by_key(subject, l.project.as_deref(), &key).await?
                && other.id != l.id
            {
                return Err(ExtractError::Invalid(format!("judul sudah dipakai pelajaran lain: {} ({})", other.title, other.id)));
            }
            l.title = t.to_string();
            l.title_key = key;
        }
        if let Some(d) = e.detail.as_deref() {
            l.detail = d.trim().to_string();
        }
        if let Some(k) = e.kind.as_deref().map(str::trim).filter(|k| !k.is_empty()) {
            l.kind = LessonKind::parse(k);
        }
        l.curated_at = Some(now.clone());
        l.updated_at = now.clone();
        self.store.put_lesson(&l).await?;
        if let Some(st) = close_review
            && let Some(mut r) = self.store.get_review(&crate::evaluate::lesson_review_id(&l.id)).await?
            && r.status == ReviewStatus::Open
        {
            r.status = st;
            r.note = reason.map(str::to_string);
            r.resolved_at = Some(now);
            self.store.put_review(&r).await?;
        }
        Ok(l)
    }

    /// Tulis kandidat pelajaran dari sebuah sesi (atau untuk sebuah proyek). Selalu lahir
    /// sebagai `candidate` dengan item review terbuka: yang menulis bukan yang menyetujui.
    pub async fn create_lesson(&self, subject: &str, c: &LessonCreate) -> Result<Lesson> {
        let kind = LessonKind::parse_strict(&c.kind).ok_or_else(|| {
            ExtractError::Invalid(format!(
                "jenis pelajaran tidak dikenal: {} (convention|correction|pitfall|discovery|workflow|debugging_pattern)",
                c.kind
            ))
        })?;
        let title = c.title.trim();
        let detail = c.detail.trim();
        let key = Lesson::title_key_of(title);
        if key.is_empty() || detail.is_empty() {
            return Err(ExtractError::Invalid("judul dan isi pelajaran wajib diisi".into()));
        }
        let applicability = c.applicability.as_deref().map(str::trim).unwrap_or_default();
        // Memori dibagikan ke semua agent proyek ini: rahasia tidak boleh masuk.
        let (_, hits) =
            memory_core::privacy::redact(&format!("{title}\n{detail}\n{applicability}\n{}", c.tags.join(" ")), &self.cfg.privacy);
        if hits > 0 {
            return Err(ExtractError::Invalid(
                "pelajaran memuat rahasia (token/kredensial); deskripsikan saja, jangan sertakan nilainya".into(),
            ));
        }
        let lock = self.subject_lock(subject).await;
        let _g = lock.lock().await;
        let mut project = c.project.as_deref().map(str::trim).filter(|p| !p.is_empty()).map(str::to_string);
        let mut source_session = None;
        if let Some(sid) = c.session_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let sid = crate::session::clean_session_id(sid);
            let s = self
                .store
                .get_session(&sid)
                .await?
                .filter(|s| s.subject == subject)
                .ok_or_else(|| ExtractError::Invalid(format!("sesi {sid} tidak ada")))?;
            if project.is_none() {
                project = s.project.clone();
            }
            source_session = Some(sid);
        }
        if project.is_none() && source_session.is_none() {
            return Err(ExtractError::Invalid("isi `session_id` (sesi sumber) atau `project`".into()));
        }
        let mut evidence_events: Vec<String> = Vec::new();
        for id in &c.evidence_events {
            let (sess, _, _) =
                memory_core::trace::parse_event_id(id).ok_or_else(|| ExtractError::Invalid(format!("ID event tidak valid: {id}")))?;
            if source_session.as_deref().is_some_and(|s| s != sess) {
                return Err(ExtractError::Invalid(format!("event {id} bukan dari sesi sumber")));
            }
            if !evidence_events.contains(id) {
                evidence_events.push(id.trim().to_string());
            }
        }
        if let Some(other) = self.store.lesson_by_key(subject, project.as_deref(), &key).await? {
            return Err(ExtractError::Invalid(format!(
                "pelajaran berjudul sama sudah ada: {} ({}, status {})",
                other.title, other.id, other.status
            )));
        }
        let now = now_rfc3339();
        let l = Lesson {
            id: det_id(&["lesson", subject, project.as_deref().unwrap_or(""), &key]),
            subject: subject.to_string(),
            project,
            kind,
            title: title.to_string(),
            title_key: key,
            detail: detail.to_string(),
            status: "candidate".into(),
            applicability: applicability.to_string(),
            tags: clean_tags(&c.tags),
            origin: "authored".into(),
            source_session,
            evidence_events,
            created_at: now.clone(),
            updated_at: now,
            ..Default::default()
        };
        self.store.put_lesson(&l).await?;
        self.open_lesson_review(&l).await?;
        Ok(l)
    }
}

/// Hasil `recategorize_facts`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct RecategorizeReport {
    pub dry_run: bool,
    pub scanned: usize,
    pub changed: usize,
    /// Jumlah per perubahan `lama -> baru`.
    pub by_change: std::collections::BTreeMap<String, usize>,
    /// Contoh (maks. 30): `[id, pelaku, predikat, lama, baru]`.
    pub samples: Vec<[String; 5]>,
}

impl Pipeline {
    /// Terapkan aturan kategori fakta (F2, [`normalize_fact_category`]) ke fakta aktif yang
    /// sudah ada. Bawaan dry-run. Hanya fakta yang kategorinya berubah yang ditulis ulang,
    /// agar tidak memicu penulisan massal (value log SurrealKV pernah membengkak karenanya).
    pub async fn recategorize_facts(&self, subject: &str, apply: bool) -> Result<RecategorizeReport> {
        let lock = self.subject_lock(subject).await;
        let _g = lock.lock().await;
        let facts = self.store.list_facts(subject, Some(FactStatus::Active), 1_000_000).await?;
        let mut kinds: HashMap<String, (EntityKind, String)> = HashMap::new();
        let mut rep = RecategorizeReport { dry_run: !apply, scanned: facts.len(), ..Default::default() };
        for mut f in facts {
            let (kind, name) = match kinds.get(&f.entity_id) {
                Some(k) => k.clone(),
                None => {
                    let k =
                        self.store.get_entity(&f.entity_id).await?.map(|e| (e.kind, e.name)).unwrap_or((EntityKind::Person, String::new()));
                    kinds.insert(f.entity_id.clone(), k.clone());
                    k
                }
            };
            let check = normalize_fact_category(&f.category, &f.predicate, kind);
            let new_cat = check.category.as_str();
            if new_cat == f.category {
                continue;
            }
            rep.changed += 1;
            *rep.by_change.entry(format!("{} -> {new_cat}", if f.category.is_empty() { "(kosong)" } else { &f.category })).or_default() +=
                1;
            if rep.samples.len() < 30 {
                rep.samples.push([f.id.clone(), name, f.predicate.clone(), f.category.clone(), new_cat.to_string()]);
            }
            if apply {
                f.category = new_cat.to_string();
                if check.changed {
                    f.exclusive = false;
                }
                self.store.put_fact(&f).await?;
            }
        }
        Ok(rep)
    }
}
